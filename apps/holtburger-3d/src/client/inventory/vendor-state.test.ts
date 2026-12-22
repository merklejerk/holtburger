import { afterEach, describe, expect, it, vi } from "vitest";
import { UiIconRepository } from "../widgets/ui-icon-repository";
import {
	ClientEntityMirror,
	type ClientEntityFacts,
} from "../world/entity-mirror";
import {
	emptyPlayerSummary,
	entityFacts,
} from "../world/entity-mirror.test-support";
import type { ClientLifecycleSessionEvent } from "../session/lifecycle-session";
import {
	ClientVendorState,
	type VendorOffer,
	type VendorQuote,
	type VendorDraft,
	type VendorPreview,
	type VendorSession,
	type VendorSnapshot,
} from "./vendor-state";
import { controlledPromise } from "../session/lifecycle-session.test-support";
import { CLIENT_TUNING } from "../settings/tuning";

const cleanups: (() => void)[] = [];
afterEach(() => {
	for (const cleanup of cleanups.splice(0)) cleanup();
	vi.useRealTimers();
});
const vendorId = 100;
const stackOffer: VendorOffer = {
	guid: 200,
	wcid: 200,
	name: "Component",
	item_type: 0x1000,
	category: "spell-components",
	stack_count: 10,
	stackable: true,
	supply: null,
	icon: { base: 1, overlay: null, underlay: null, uiEffects: 0 },
	price: { kind: "quoted", amount: 20, quantity: 10 },
	equipment_cantrip: null,
};
const singleOffer: VendorOffer = {
	...stackOffer,
	guid: 201,
	wcid: 201,
	name: "Sword",
	item_type: 1,
	category: "weapons",
	stack_count: 1,
	stackable: false,
};
const catalog: VendorSnapshot = {
	vendor: vendorId,
	currency: { wcid: 273, name: "Pyreals" },
	offers: [singleOffer, stackOffer],
};
const blank: VendorQuote = {
	buys: [],
	sells: [],
	currencies: [{ wcid: 273, name: "Pyreals", current: 3000, projected: 3000 }],
	affordable: true,
};

async function fixture(
	initialDistance: number | null = 0,
	extra: readonly ClientEntityFacts[] = [],
) {
	let vendorDistance = initialDistance;
	const entities = new ClientEntityMirror();
	entities.commit(
		entities.prepareSnapshot(
			{
				projectileSupply: { kind: "not-applicable" },
				player: emptyPlayerSummary,
				worldContainer: { kind: "closed" },
				entities: [
					entityFacts(1, {
						storage: {
							kind: "container",
							roster: "announced",
							itemCapacity: 24,
							packCapacity: 7,
						},
					}),
					entityFacts(vendorId),
					...[10, 11, 12].map((id, index) =>
						entityFacts(id, {
							ownedByPlayer: true,
							vendorSale: { vendor: vendorId, accepted: true },
							location: {
								kind: "contained",
								parentGuid: 1,
								slot: { kind: "item", index },
							},
						}),
					),
					...extra,
				],
			},
			1,
		),
	);
	const listeners = new Set<(event: ClientLifecycleSessionEvent) => void>();
	const emit = (event: ClientLifecycleSessionEvent) => {
		for (const listener of listeners) listener(event);
	};
	const requests: Array<
		{ draft: VendorDraft } & ReturnType<typeof controlledPromise<VendorPreview>>
	> = [];
	const previewVendor = vi.fn<VendorSession["previewVendor"]>((draft) => {
		const reply = controlledPromise<VendorPreview>();
		requests.push({ draft, ...reply });
		return reply.promise;
	});
	const submitVendor = vi.fn<VendorSession["submitVendor"]>(async () => {});
	const failure = vi.fn();
	const onClosed = vi.fn<(offers: ReadonlySet<number>) => void>();
	const icons = new UiIconRepository({
		prepare: async (requests) =>
			requests.map(({ key }) => ({
				kind: "ready",
				key,
				image: new Uint8Array([1]),
			})),
		createImage: async () => "blob:fixture",
		revokeImage: vi.fn(),
		report: vi.fn(),
	});
	const model = new ClientVendorState(
		{
			entities,
			vendorSnapshot: () => catalog,
			previewVendor,
			submitVendor,
			componentTargets: async () => {
				throw new Error("No targets in queue fixture");
			},
			setComponentTargets: async () => {
				throw new Error("No targets in queue fixture");
			},
			subscribe: (listener) => {
				listeners.add(listener);
				return () => listeners.delete(listener);
			},
		},
		icons,
		failure,
		() => vendorDistance,
		async () =>
			new Map([
				[
					1,
					{
						id: 1,
						wcid: stackOffer.wcid,
						name: stackOffer.name,
						category: "scarab",
						artwork: { kind: "failed", detail: "No fixture artwork" },
					},
				],
			]),
		onClosed,
	);
	const pending = () => {
		const request = requests.at(-1);
		if (request === undefined) throw new Error("No pending quote");
		return request;
	};
	const respond = (result: VendorPreview, request = pending()) => {
		request.resolve(result);
		return request.promise;
	};
	const answer = (quote: VendorQuote, request = pending()) =>
		respond({ kind: "ready", draft: request.draft, quote }, request);
	await answer(blank);
	cleanups.push(() => {
		model.destroy();
		icons.dispose();
	});
	return {
		model,
		entities,
		icons,
		emit,
		pending,
		answer,
		respond,
		previewVendor,
		submitVendor,
		failure,
		onClosed,
		setVendorDistance: (distance: number | null) => {
			vendorDistance = distance;
		},
	};
}

function buy(model: ClientVendorState, item: number, amount?: number): void {
	model.queueBuy(item);
	const request = model.read()?.quantityRequest;
	if (request !== null && request !== undefined)
		model.confirmBuyQuantity(item, amount ?? request.initialAmount);
}

describe("vendor draft presentation", () => {
	it("offers restocking only while the vendor carries a mapped component", async () => {
		const f = await fixture();
		await Promise.resolve();
		expect(f.model.read()).toMatchObject({
			hasComponentOffers: true,
			canFill: true,
		});

		f.emit({
			type: "vendor-snapshot",
			vendor: {
				...catalog,
				offers: [singleOffer, { ...stackOffer, wcid: 999 }],
			},
		});
		await f.answer(blank);
		expect(f.model.read()).toMatchObject({
			hasComponentOffers: false,
			canFill: false,
		});
		const calls = f.previewVendor.mock.calls.length;
		expect(f.model.fillComponents()).toBe(
			"This vendor doesn’t sell spell components.",
		);
		expect(f.previewVendor).toHaveBeenCalledTimes(calls);

		f.emit({
			type: "vendor-snapshot",
			vendor: { ...catalog, offers: [{ ...stackOffer, category: "gems" }] },
		});
		await f.answer(blank);
		expect(f.model.read()).toMatchObject({
			hasComponentOffers: true,
			canFill: true,
		});
	});

	it("reports a plain quote returned for a component fill request", async () => {
		const f = await fixture();
		await Promise.resolve();
		expect(f.model.fillComponents()).toBeNull();
		await f.answer(blank);
		expect(f.failure).toHaveBeenCalledExactlyOnceWith(
			"The vendor returned a preview for a different request.",
		);
		expect(f.model.read()).toMatchObject({ queue: [], canFill: true });
	});

	it("accepts fill through the same quote and retires fill intent after acceptance", async () => {
		const f = await fixture();
		await Promise.resolve();
		const options = { category: "scarab", budget: 300 } as const;
		expect(f.model.fillComponents(options)).toBeNull();
		const request = f.pending();
		expect(f.previewVendor.mock.lastCall?.[1]).toEqual(options);
		expect(f.model.fillComponents(options)).toBe(
			"The vendor trade queue is unavailable.",
		);
		const line = {
			item: stackOffer.guid,
			amount: 3,
			total: 30,
			merge_key: stackOffer.wcid,
		};
		const draft = {
			...request.draft,
			buys: [{ item: line.item, amount: line.amount }],
		};
		const quote = { ...blank, buys: [line] };
		await f.respond({
			kind: "ready",
			draft,
			quote,
			fill: {
				shortfalls: [{ name: stackOffer.name, quantity: 2 }],
				budgetReached: false,
			},
		});
		expect(f.model.read()?.queue[0]?.amount).toBe(3);
		expect(f.model.read()?.fillFeedback).toContain(`2 ${stackOffer.name}`);
		expect(f.submitVendor).not.toHaveBeenCalled();
		f.emit({ type: "vendor-snapshot", vendor: catalog });
		expect(f.previewVendor.mock.lastCall?.[1]).toBeUndefined();
		expect(f.pending().draft).toEqual(draft);
		await f.answer(quote);
		expect(f.model.read()?.fillFeedback).toContain(`2 ${stackOffer.name}`);
		f.model.clear();
		expect(f.model.read()?.fillFeedback).toBeNull();
	});
	it("updates actor presentation without requoting or replacing a quantity request", async () => {
		const f = await fixture();
		f.model.queueBuy(stackOffer.guid);
		const request = f.model.read()?.quantityRequest;
		expect(request).toMatchObject({ item: stackOffer.guid });
		const count = f.previewVendor.mock.calls.length;
		const actor = entityFacts(vendorId);
		if (actor.description.kind !== "known")
			throw new Error("Expected described vendor");
		const delta = {
			upserts: [
				{
					...actor,
					description: { ...actor.description, name: "Renamed vendor" },
					isHostile: true,
				},
			],
			removed: [],
			player: null,
			projectileSupply: null,
			worldContainer: null,
		};
		const prepared = f.entities.prepareDelta(delta);
		if (prepared === null) throw new Error("Expected prepared delta");
		f.entities.commit(prepared);
		f.emit({ type: "entities", delta });
		expect(f.model.read()).toMatchObject({
			name: "Renamed vendor",
			pending: false,
		});
		expect(f.model.read()?.quantityRequest).toBe(request);
		expect(f.previewVendor).toHaveBeenCalledTimes(count);
	});

	it.each([
		{
			name: "health",
			guid: 1,
			patch: {
				health: { instanceSequence: 1, fraction: 0.5, observedAtSeconds: 1 },
			},
			removed: [],
			previews: 0,
		},
		{
			name: "owned item",
			guid: 10,
			patch: { vendorSale: { vendor: vendorId, accepted: false } },
			removed: [],
			previews: 1,
		},
		{
			name: "inventory addition",
			guid: 20,
			patch: {
				ownedByPlayer: true,
				location: {
					kind: "contained",
					parentGuid: 1,
					slot: { kind: "item", index: 4 },
				},
			},
			removed: [],
			previews: 1,
		},
		{
			name: "inventory removal",
			guid: null,
			patch: {},
			removed: [10],
			previews: 1,
		},
		{
			name: "container hydration",
			guid: 1,
			patch: {
				storage: {
					kind: "container",
					roster: "awaiting",
					itemCapacity: 24,
					packCapacity: 7,
				},
			},
			removed: [],
			previews: 1,
		},
	] satisfies {
		name: string;
		guid: number | null;
		patch: Partial<ClientEntityFacts>;
		removed: number[];
		previews: number;
	}[])(
		"requests $previews previews after a $name change",
		async ({ guid, patch, removed, previews }) => {
			const f = await fixture();
			const before = f.previewVendor.mock.calls.length;
			const read = f.entities.read();
			if (read.kind !== "current") throw new Error("Expected current entities");
			const upserts =
				guid === null
					? []
					: [
							{
								...(read.level.entities.get(guid) ?? entityFacts(guid)),
								...patch,
							},
						];
			const delta = {
				upserts,
				removed,
				player: null,
				projectileSupply: null,
				worldContainer: null,
			};
			const prepared = f.entities.prepareDelta(delta);
			if (prepared === null) throw new Error("Expected prepared delta");
			f.entities.commit(prepared);
			f.emit({ type: "entities", delta });
			expect(f.model.read()?.pending).toBe(previews > 0);
			expect(f.previewVendor).toHaveBeenCalledTimes(before + previews);
		},
	);

	it("revalidates balance changes during a candidate without losing it or extending its deadline", async () => {
		vi.useFakeTimers();
		const f = await fixture();
		buy(f.model, stackOffer.guid, 37);
		const old = f.pending();
		vi.advanceTimersByTime(CLIENT_TUNING.vendor.previewTimeoutMs / 2);
		const delta = {
			upserts: [],
			removed: [],
			player: { ...emptyPlayerSummary, pyrealBalance: 2500 },
			projectileSupply: null,
			worldContainer: null,
		};
		const prepared = f.entities.prepareDelta(delta);
		if (prepared === null) throw new Error("Expected prepared delta");
		f.entities.commit(prepared);
		f.emit({ type: "entities", delta });
		expect(f.pending()).not.toBe(old);
		expect(f.pending().draft).toEqual(old.draft);
		await f.answer(blank, old);
		expect(f.model.read()?.pending).toBe(true);
		vi.advanceTimersByTime(CLIENT_TUNING.vendor.previewTimeoutMs / 2);
		expect(f.model.read()?.pending).toBe(false);
		expect(f.failure).toHaveBeenCalledWith(
			expect.stringContaining("timed out"),
		);
	});

	it.each(["buy", "sell"] as const)(
		"captures %s queue removal without retargeting a later draft",
		async (side) => {
			const f = await fixture();
			const item = side === "buy" ? singleOffer.guid : 10;
			const quote: VendorQuote = {
				...blank,
				[side === "buy" ? "buys" : "sells"]: [
					{ item, amount: 1, total: 100, merge_key: null },
				],
			};
			const queue = async () => {
				if (side === "buy") buy(f.model, item);
				else f.model.queueSell(item);
				await f.answer(quote);
				const cell = f.model.read()?.queue[0];
				if (cell === undefined) throw new Error("Expected queued item");
				const remove = f.model.captureRemoval(cell.key);
				if (remove === null) throw new Error("Expected removable item");
				return remove;
			};
			const remove = await queue();
			remove();
			expect(f.pending().draft).toEqual({
				vendor: vendorId,
				buys: [],
				sells: [],
			});
			await f.answer(blank);
			await queue();
			const requests = f.previewVendor.mock.calls.length;
			remove();
			expect(f.previewVendor).toHaveBeenCalledTimes(requests);
			expect(f.model.read()?.queue).toHaveLength(1);
		},
	);

	it("refuses drag removal while quoting or paying and after a quote changes", async () => {
		const f = await fixture();
		buy(f.model, singleOffer.guid);
		const quote = {
			...blank,
			buys: [
				{ item: singleOffer.guid, amount: 1, total: 100, merge_key: null },
			],
		};
		await f.answer(quote);
		const cell = f.model.read()?.queue[0];
		if (cell === undefined) throw new Error("Expected purchase cell");
		const remove = f.model.captureRemoval(cell.key);
		if (remove === null) throw new Error("Expected removable item");
		expect(f.model.captureRemoval("missing")).toBeNull();
		f.emit({ type: "vendor-snapshot", vendor: catalog });
		expect(f.model.captureRemoval(cell.key)).toBeNull();
		remove();
		await f.answer({ ...quote });
		const requests = f.previewVendor.mock.calls.length;
		remove();
		expect(f.previewVendor).toHaveBeenCalledTimes(requests);
		expect(f.model.read()?.queue).toHaveLength(1);
		const removeBeforePayment = f.model.captureRemoval(cell.key);
		if (removeBeforePayment === null)
			throw new Error("Expected removable item before payment");
		f.model.trade();
		expect(f.submitVendor).toHaveBeenCalledTimes(1);
		removeBeforePayment();
		expect(f.previewVendor).toHaveBeenCalledTimes(requests);
		expect(f.model.read()?.queue).toHaveLength(1);
		expect(f.model.captureRemoval(cell.key)).toBeNull();
	});

	it("stages Main Pack's direct items without offering the character", async () => {
		const f = await fixture();
		expect(f.model.acceptsSaleDrop(vendorId, 1)).toBe(true);
		f.model.queueSell(1);
		expect(f.pending().draft.sells).toEqual([10, 11, 12]);
	});

	it("quotes eligible pack contents together and retains existing purchases", async () => {
		const pack = entityFacts(20, {
			ownedByPlayer: true,
			location: {
				kind: "contained",
				parentGuid: 1,
				slot: { kind: "pack", index: 0, entryKind: "container" },
			},
			storage: {
				kind: "container",
				roster: "announced",
				itemCapacity: 24,
				packCapacity: 0,
			},
			vendorSale: { vendor: vendorId, accepted: false },
		});
		const children = [21, 22, 23].map((guid) =>
			entityFacts(guid, {
				ownedByPlayer: true,
				location: {
					kind: "contained",
					parentGuid: pack.guid,
					slot: { kind: "item", index: guid },
				},
				vendorSale: { vendor: vendorId, accepted: guid !== 23 },
			}),
		);
		const f = await fixture(0, [pack, ...children]);
		buy(f.model, singleOffer.guid);
		await f.answer({
			...blank,
			buys: [{ item: singleOffer.guid, amount: 1, total: 10, merge_key: null }],
		});
		const count = f.previewVendor.mock.calls.length;
		expect(f.model.inventoryItemUnavailable(pack.guid)).toBe(false);
		expect(f.model.acceptsSaleDrop(vendorId, pack.guid)).toBe(true);
		f.model.queueSell(pack.guid);
		expect(f.previewVendor).toHaveBeenCalledTimes(count + 1);
		expect(f.pending().draft).toEqual({
			vendor: vendorId,
			buys: [{ item: singleOffer.guid, amount: 1 }],
			sells: [21, 22],
		});
		await f.answer({
			...blank,
			sells: [21, 22].map((item) => ({
				item,
				amount: 1,
				total: 10,
				merge_key: null,
			})),
		});
		expect(f.model.acceptsSaleDrop(vendorId, pack.guid)).toBe(false);
		f.model.queueSell(pack.guid);
		expect(f.previewVendor).toHaveBeenCalledTimes(count + 1);
	});

	it("expires a refreshed preview without losing the committed draft or accepting late replies", async () => {
		vi.useFakeTimers();
		const f = await fixture();
		f.model.queueSell(10);
		const sale = { item: 10, amount: 1, total: 10, merge_key: null };
		await f.answer({ ...blank, sells: [sale] });
		f.model.queueSell(11);
		vi.advanceTimersByTime(CLIENT_TUNING.vendor.previewTimeoutMs / 2);
		f.emit({ type: "vendor-snapshot", vendor: catalog });
		const abandoned = f.pending();
		vi.advanceTimersByTime(CLIENT_TUNING.vendor.previewTimeoutMs / 2);
		expect(f.model.read()?.pending).toBe(false);
		expect(f.model.read()?.queue.flatMap((cell) => cell.sources)).toEqual([10]);
		expect(f.failure).toHaveBeenCalledWith(
			expect.stringContaining("timed out"),
		);
		await f.answer(blank, abandoned);
		expect(f.model.read()?.queue.flatMap((cell) => cell.sources)).toEqual([10]);
		f.model.queueSell(12);
		expect(f.pending().draft.sells).toEqual([10, 12]);
		await f.answer({ ...blank, sells: [sale, { ...sale, item: 12 }] });
		expect(f.model.read()?.canTrade).toBe(true);
	});

	it("retires pending previews on resync and ignores their late replies", async () => {
		const f = await fixture();
		f.model.queueSell(10);
		const abandoned = f.pending();
		f.emit({ type: "resyncing" });
		await f.answer(
			{
				...blank,
				sells: [{ item: 10, amount: 1, total: 10, merge_key: null }],
			},
			abandoned,
		);
		expect(f.model.read()?.queue).toEqual([]);
		expect(f.model.acceptsDrop(vendorId)).toBe(false);
		f.model.close();
		expect(f.model.read()).toBeNull();
	});

	it.each([
		{
			type: "exit-requested",
			exit: { cause: "explicit-disconnect", diagnostic: "Disconnected" },
		},
		{
			type: "lifecycle",
			lifecycle: {
				kind: "portal-space",
				worldGeneration: 2,
				cause: "teleport",
			},
		},
		{
			type: "trade-snapshot",
			trade: {
				trade: {
					revision: 1,
					partner_guid: 2,
					initiator_guid: 1,
					self_side: { guid: 1, accepted: false, items: [] },
					partner_side: { guid: 2, accepted: false, items: [] },
				},
				pending_items: [],
			},
		},
	] satisfies ClientLifecycleSessionEvent[])(
		"keeps $type closure through passive catalog updates",
		async (event) => {
			const f = await fixture();
			f.emit(event);
			expect(f.model.read()).toBeNull();
			f.emit({ type: "vendor-snapshot", vendor: catalog });
			expect(f.model.read()).toBeNull();
		},
	);

	it("keeps dismissal across catalog and recovery updates, then reopens on approach", async () => {
		const f = await fixture();
		expect(f.model.read()?.vendor).toBe(vendorId);
		f.model.close();
		const requestsBeforeRefresh = f.previewVendor.mock.calls.length;
		const updated = {
			...catalog,
			offers: [{ ...singleOffer, name: "Appraised Sword" }],
		};
		for (let refresh = 0; refresh < 3; refresh++) {
			f.emit({ type: "vendor-snapshot", vendor: updated });
			expect(f.previewVendor).toHaveBeenCalledTimes(requestsBeforeRefresh);
			expect(f.model.read()).toBeNull();
		}
		f.emit({ type: "vendor-approached", vendor: updated });
		expect(f.previewVendor).toHaveBeenCalledTimes(requestsBeforeRefresh + 1);
		await f.answer(blank);
		expect(
			f.model.read()?.sections.flatMap((section) => section.cells),
		).toMatchObject([{ name: "Appraised Sword" }]);
	});

	it("preserves an open draft through approach and snapshot refreshes", async () => {
		const f = await fixture();
		buy(f.model, stackOffer.guid);
		const quote = {
			...blank,
			buys: [{ item: stackOffer.guid, amount: 10, total: 20, merge_key: 500 }],
		};
		await f.answer(quote);
		for (const type of ["vendor-snapshot", "vendor-approached"] as const) {
			f.emit({ type, vendor: catalog });
			expect(f.pending().draft.buys).toEqual([
				{ item: stackOffer.guid, amount: 10 },
			]);
			await f.answer(quote);
			expect(f.model.read()?.queue).toHaveLength(1);
		}
	});

	it("retires the catalog on null and opens a new interaction after switching vendors", async () => {
		const f = await fixture();
		f.emit({ type: "vendor-snapshot", vendor: null });
		expect(f.model.read()).toBeNull();
		f.emit({ type: "vendor-snapshot", vendor: catalog });
		expect(f.model.read()).toBeNull();
		f.emit({
			type: "vendor-approached",
			vendor: { ...catalog, vendor: vendorId + 1 },
		});
		await f.answer(blank);
		expect(f.model.read()?.vendor).toBe(vendorId + 1);
		expect(f.pending().draft.buys).toEqual([]);
	});

	it("closes at the reach limit and checks again when Trade is pressed", async () => {
		const f = await fixture();
		f.model.queueSell(10);
		await f.answer({
			...blank,
			sells: [{ item: 10, amount: 1, total: 1, merge_key: null }],
		});
		f.setVendorDistance(CLIENT_TUNING.vendor.maximumDistanceMeters);
		expect(f.model.read()?.canTrade).toBe(true);
		f.setVendorDistance(CLIENT_TUNING.vendor.maximumDistanceMeters + 0.01);
		f.model.trade();
		expect(f.submitVendor).not.toHaveBeenCalled();
		expect(f.model.read()).toBeNull();
	});

	it("waits for a measured pose and closes when a previously seen vendor vanishes", async () => {
		const f = await fixture(null);
		expect(f.model.acceptsDrop(vendorId)).toBe(false);
		expect(f.model.read()).not.toBeNull();
		f.setVendorDistance(0);
		expect(f.model.acceptsDrop(vendorId)).toBe(true);
		// Reading before reconcileRange() must not latch pose availability.
		f.setVendorDistance(null);
		expect(f.model.read()).not.toBeNull();
		f.setVendorDistance(0);
		f.model.reconcileRange();
		f.setVendorDistance(null);
		expect(f.model.read()).toBeNull();
		f.model.reconcileRange();
		f.setVendorDistance(0);
		expect(f.model.read()).toBeNull();
	});

	it("closes the open panel when reconcileRange observes distance beyond the limit", async () => {
		const f = await fixture(CLIENT_TUNING.vendor.maximumDistanceMeters + 1);
		expect(f.model.read()).toBeNull();
		f.model.reconcileRange();
		f.setVendorDistance(0);
		expect(f.model.read()).toBeNull();
	});

	it("keeps read() pure without calling previewVendor or mutating icon ownership", async () => {
		const f = await fixture(null);
		await f.answer(blank);
		f.previewVendor.mockClear();
		const retainSpy = vi.spyOn(f.icons, "retain");
		const releaseSpy = vi.spyOn(f.icons, "release");
		expect(f.model.read()).toBe(f.model.read());
		expect(f.model.read()?.vendor).toBe(vendorId);
		f.setVendorDistance(CLIENT_TUNING.vendor.maximumDistanceMeters + 1);
		expect(f.model.read()).toBeNull();
		f.setVendorDistance(0);
		f.model.reconcileRange();
		expect(f.model.read()).toBe(f.model.read());
		expect(f.model.read()?.vendor).toBe(vendorId);
		expect(f.previewVendor).not.toHaveBeenCalled();
		expect(retainSpy).not.toHaveBeenCalled();
		expect(releaseSpy).not.toHaveBeenCalled();
	});

	it("keeps sale admission idempotent and blocks trading an unaffordable quote", async () => {
		const f = await fixture();
		f.model.queueSell(10);
		await f.answer({
			...blank,
			sells: [{ item: 10, amount: 1, total: 1, merge_key: null }],
		});
		const previews = f.previewVendor.mock.calls.length;
		f.model.queueSell(10);
		expect(f.previewVendor).toHaveBeenCalledTimes(previews);
		buy(f.model, stackOffer.guid);
		await f.answer({
			...blank,
			buys: [
				{ item: stackOffer.guid, amount: 10, total: 5000, merge_key: 500 },
			],
			sells: [{ item: 10, amount: 1, total: 1, merge_key: null }],
			affordable: false,
			currencies: [
				{ wcid: 273, name: "Pyreals", current: 3000, projected: -1999 },
			],
		});
		expect(f.model.read()?.canTrade).toBe(false);
		f.model.trade();
		expect(f.submitVendor).not.toHaveBeenCalled();
	});

	it("prompts before adding stackables, and restricts finite offers to whole objects", async () => {
		const f = await fixture();
		f.emit({
			type: "vendor-snapshot",
			vendor: { ...catalog, offers: [{ ...stackOffer, supply: 10 }] },
		});
		await f.answer(blank);
		const previous = f.previewVendor.mock.calls.length;
		f.model.queueBuy(stackOffer.guid);
		expect(f.model.read()?.quantityRequest).toMatchObject({
			minAmount: 10,
			maxAmount: 10,
			initialAmount: 10,
		});
		expect(f.previewVendor).toHaveBeenCalledTimes(previous);
		f.model.confirmBuyQuantity(stackOffer.guid, 9);
		expect(f.model.read()?.quantityRequest).not.toBeNull();
		f.model.confirmBuyQuantity(stackOffer.guid, 10);
		expect(f.pending().draft.buys).toEqual([
			{ item: stackOffer.guid, amount: 10 },
		]);
		await f.answer({
			...blank,
			buys: [{ item: stackOffer.guid, amount: 10, total: 20, merge_key: 500 }],
		});
		f.model.queueBuy(stackOffer.guid);
		expect(f.model.read()?.quantityRequest).toBeNull();
		f.emit({ type: "vendor-snapshot", vendor: catalog });
		await f.answer({
			...blank,
			buys: [{ item: stackOffer.guid, amount: 10, total: 20, merge_key: 500 }],
		});
		f.model.queueBuy(stackOffer.guid);
		expect(f.model.read()?.quantityRequest).toMatchObject({
			minAmount: 1,
			maxAmount: 0x7fff_ffff - 10,
			initialAmount: 10,
		});
		f.model.cancelBuyQuantity();
		expect(f.model.read()?.quantityRequest).toBeNull();
	});

	it("uses retail category order and admits whole offer stacks only after a matching quote", async () => {
		const f = await fixture();
		expect(f.model.read()?.sections.map((section) => section.name)).toEqual([
			"Spell Components",
			"Weapons",
		]);
		buy(f.model, stackOffer.guid);
		expect(f.pending().draft.buys).toEqual([
			{ item: stackOffer.guid, amount: stackOffer.stack_count },
		]);
		expect(f.model.read()?.queue).toEqual([]);
		expect(f.model.read()?.canTrade).toBe(false);
		await f.answer({
			...blank,
			buys: [{ item: stackOffer.guid, amount: 10, total: 20, merge_key: 500 }],
		});
		expect(f.model.read()?.queue).toMatchObject([
			{ amount: 10, total: 20, side: "buy", sources: [stackOffer.guid] },
		]);
		buy(f.model, stackOffer.guid);
		expect(f.pending().draft.buys).toEqual([
			{ item: stackOffer.guid, amount: 20 },
		]);
	});

	it("merges only compatible stackables and preserves each sale source behind the cell", async () => {
		const f = await fixture();
		f.model.queueSell(10);
		const first = { item: 10, amount: 80, total: 40, merge_key: 900 };
		await f.answer({ ...blank, sells: [first] });
		f.model.queueSell(11);
		const second = { item: 11, amount: 80, total: 40, merge_key: 900 };
		await f.answer({ ...blank, sells: [first, second] });
		f.model.queueSell(12);
		const third = { item: 12, amount: 1, total: 3, merge_key: null };
		await f.answer({ ...blank, sells: [first, second, third] });
		const queue = f.model.read()?.queue;
		expect(queue).toMatchObject([
			{ amount: 160, total: 80, sources: [11, 10] },
			{ amount: 1, sources: [12] },
		]);
		const merged = queue?.[0];
		if (merged === undefined) throw new Error("Expected merged cell");
		f.model.remove(merged);
		expect(f.pending().draft.sells).toEqual([12]);
	});

	it("keeps nonstackable purchases separate and removes one copy at a time", async () => {
		const f = await fixture();
		buy(f.model, singleOffer.guid);
		await f.answer({
			...blank,
			buys: [
				{ item: singleOffer.guid, amount: 1, total: 100, merge_key: null },
			],
		});
		buy(f.model, singleOffer.guid);
		await f.answer({
			...blank,
			buys: [
				{ item: singleOffer.guid, amount: 2, total: 200, merge_key: null },
			],
		});
		const queue = f.model.read()?.queue;
		expect(queue).toMatchObject([
			{ amount: 1, total: 100 },
			{ amount: 1, total: 100 },
		]);
		const cell = queue?.[0];
		if (cell === undefined) throw new Error("Expected purchase cell");
		f.model.remove(cell);
		expect(f.pending().draft.buys).toEqual([
			{ item: singleOffer.guid, amount: 1 },
		]);
	});

	it("rejects a sale candidate without changing the admitted draft", async () => {
		const f = await fixture();
		buy(f.model, stackOffer.guid);
		const quote = {
			...blank,
			buys: [{ item: stackOffer.guid, amount: 10, total: 20, merge_key: 500 }],
		};
		await f.answer(quote);
		f.model.queueSell(10);
		await f.respond({ kind: "rejected", reason: "This item is retained" });
		expect(f.failure).toHaveBeenCalledWith("This item is retained");
		expect(f.model.read()?.queue).toHaveLength(1);
		expect(f.model.read()?.canTrade).toBe(true);
		f.model.trade();
		expect(f.submitVendor.mock.lastCall?.[0].draft.sells).toEqual([]);
	});

	it("preserves a pending addition across stock refresh and ignores superseded replies", async () => {
		const f = await fixture();
		buy(f.model, stackOffer.guid);
		const old = f.pending();
		f.emit({ type: "vendor-snapshot", vendor: catalog });
		expect(f.pending().draft).toEqual(old.draft);
		expect(f.pending()).not.toBe(old);
		await f.answer(blank, old);
		expect(f.model.read()?.pending).toBe(true);
		await f.answer({
			...blank,
			buys: [{ item: stackOffer.guid, amount: 10, total: 20, merge_key: 500 }],
		});
		expect(f.model.read()?.queue).toHaveLength(1);
	});

	it("clears a successful purchase and retains only unsold sources after a partial sale", async () => {
		const f = await fixture();
		buy(f.model, stackOffer.guid);
		const buys = [
			{ item: stackOffer.guid, amount: 10, total: 20, merge_key: 500 },
		];
		await f.answer({ ...blank, buys });
		f.model.queueSell(10);
		const first = { item: 10, amount: 5, total: 10, merge_key: 900 };
		await f.answer({ ...blank, buys, sells: [first] });
		f.model.queueSell(11);
		await f.answer({ ...blank, buys, sells: [first, { ...first, item: 11 }] });
		f.model.trade();
		const submitted = f.submitVendor.mock.lastCall?.[0];
		if (submitted === undefined) throw new Error("No submitted trade");
		expect(submitted.draft).toEqual({
			vendor: vendorId,
			buys: [{ item: stackOffer.guid, amount: 10 }],
			sells: [10, 11],
		});
		expect(f.model.read()?.phase).toBe("selling");
		f.model.trade();
		f.emit({ type: "vendor-snapshot", vendor: catalog });
		expect(f.model.read()?.queue).toHaveLength(2);
		expect(f.submitVendor).toHaveBeenCalledTimes(1);
		f.emit({
			type: "vendor-result",
			result: {
				sequence: submitted.sequence,
				vendor: vendorId,
				sold: [10],
				sale_issue: "Sold 1 of 2 queued items",
				outcome: { kind: "completed" },
			},
		});
		expect(f.pending().draft).toEqual({
			...submitted.draft,
			buys: [],
			sells: [11],
		});
		expect(f.failure).toHaveBeenCalledWith(
			"Purchase completed. Sold 1 of 2 queued items",
		);
	});

	it("reports a completed sale followed by failed purchase without restoring sold sources", async () => {
		const f = await fixture();
		buy(f.model, stackOffer.guid);
		const buys = [
			{ item: stackOffer.guid, amount: 10, total: 20, merge_key: 500 },
		];
		await f.answer({ ...blank, buys });
		f.model.queueSell(10);
		await f.answer({
			...blank,
			buys,
			sells: [{ item: 10, amount: 1, total: 7000, merge_key: null }],
		});
		f.model.trade();
		const submitted = f.submitVendor.mock.lastCall?.[0];
		if (submitted === undefined) throw new Error("No submitted trade");
		f.emit({ type: "vendor-phase", phase: "buying" });
		expect(f.model.read()?.phase).toBe("buying");
		f.emit({
			type: "vendor-result",
			result: {
				sequence: submitted.sequence,
				vendor: vendorId,
				sold: [10],
				sale_issue: null,
				outcome: { kind: "failed", phase: "buying", message: "Out of stock" },
			},
		});
		expect(f.pending().draft.sells).toEqual([]);
		expect(f.pending().draft.buys).toEqual(submitted.draft.buys);
		expect(f.failure).toHaveBeenCalledWith(
			"Items sold; purchase failed. Out of stock",
		);
	});

	it("reports both a partial sale and a failed purchase without clearing either remainder", async () => {
		const f = await fixture();
		buy(f.model, stackOffer.guid);
		const buys = [
			{ item: stackOffer.guid, amount: 10, total: 20, merge_key: 500 },
		];
		await f.answer({ ...blank, buys });
		f.model.queueSell(10);
		const first = { item: 10, amount: 5, total: 10, merge_key: 900 };
		await f.answer({ ...blank, buys, sells: [first] });
		f.model.queueSell(11);
		await f.answer({ ...blank, buys, sells: [first, { ...first, item: 11 }] });
		f.model.trade();
		const submitted = f.submitVendor.mock.lastCall?.[0];
		if (submitted === undefined) throw new Error("No submitted trade");
		f.emit({
			type: "vendor-result",
			result: {
				sequence: submitted.sequence,
				vendor: vendorId,
				sold: [10],
				sale_issue: "Sold 1 of 2 queued items",
				outcome: {
					kind: "failed",
					phase: "buying",
					message: "Not enough currency",
				},
			},
		});
		expect(f.pending().draft).toEqual({ ...submitted.draft, sells: [11] });
		expect(f.failure).toHaveBeenCalledWith(
			"Sold 1 of 2 queued items; purchase failed. Not enough currency",
		);
	});

	it("notifies onClosed once with the closed catalog's offer GUIDs when closing manually or by range", async () => {
		const f = await fixture();
		f.model.close();
		expect(f.onClosed).toHaveBeenCalledTimes(1);
		expect([...(f.onClosed.mock.calls[0]?.[0] ?? [])]).toEqual([
			singleOffer.guid,
			stackOffer.guid,
		]);
		// Closing an already closed window does not fire again.
		f.model.close();
		expect(f.onClosed).toHaveBeenCalledTimes(1);

		// Reopening and walking out of range triggers onClosed again.
		f.emit({ type: "vendor-approached", vendor: catalog });
		await f.answer(blank);
		f.setVendorDistance(999);
		f.model.reconcileRange();
		expect(f.onClosed).toHaveBeenCalledTimes(2);
		expect([...(f.onClosed.mock.calls[1]?.[0] ?? [])]).toEqual([
			singleOffer.guid,
			stackOffer.guid,
		]);
	});
});
