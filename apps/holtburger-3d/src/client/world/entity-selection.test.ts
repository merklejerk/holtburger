import {
	ClientPointerSelectionController,
	type ClientPointerSelectionPresentationPort,
	type ClientViewportTargetResult,
} from "./pointer-selection-controller";
import { ClientEntityMirror, type ClientEntityFacts } from "./entity-mirror";
import { entityFacts } from "./entity-mirror.test-support";
import { OUTDOOR_LANDBLOCK_WORLD_SIZE } from "../../lib/game/landblocks";
import { describe, expect, it } from "vitest";
import { landblockVector3 } from "../../lib/assets/ac-frame";
import { Vec3 } from "../../lib/game/math/types";
import type { ClientLifecycleSessionEvent } from "../session/lifecycle-session";
import {
	ClientEntitySelection,
	type ClientEntitySelectionLifecyclePort,
	type ClientEntitySelectionPresentationPort,
} from "./entity-selection";
import type { ClientEntitySelectionQueryRequest } from "../session/host-contract";
import type { ClientSelectedEntityTrackingStatus } from "./selection-tracking";

describe("ClientEntitySelection", () => {
	it.each([
		{
			name: "carried",
			facts: entityFacts(12, {
				ownedByPlayer: true,
				scenePlacement: "unavailable",
				location: {
					kind: "contained",
					parentGuid: 1,
					slot: { kind: "item", index: 0 },
				},
			}),
		},
		{
			name: "worn",
			facts: entityFacts(12, {
				ownedByPlayer: true,
				scenePlacement: "unavailable",
				location: { kind: "equipped", wearerGuid: 1, mask: null },
			}),
		},
		{
			name: "external contents",
			facts: entityFacts(12, {
				worldContainerContent: true,
				scenePlacement: "unavailable",
			}),
		},
		{ name: "world item", facts: entityFacts(12) },
	])(
		"selects an inspected $name item without toggling or mutating selection on display reads",
		({ facts }) => {
			const lifecycle = new FakeLifecycle();
			lifecycle.update([facts], []);
			const selection = new ClientEntitySelection({
				lifecycle,
				presentation: () => null,
			});
			selection.select(7);
			const intent = selection.beginAcquisition("cycle");
			expect(selection.readSelectableItem(facts.guid)).toEqual(facts);
			expect(selection.selectedGuid()).toBe(7);
			expect(selection.isCurrentAcquisition(intent)).toBe(true);
			expect(selection.selectInspectedItem(facts.guid)).toBe(true);
			expect(selection.isCurrentAcquisition(intent)).toBe(false);
			expect(selection.selectInspectedItem(facts.guid)).toBe(true);
			expect(selection.selectedGuid()).toBe(facts.guid);
			selection.destroy();
		},
	);

	it("exempts accessible inspection contents from the world range check", () => {
		const lifecycle = new FakeLifecycle();
		const presentation = new FakePresentation();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => presentation,
		});
		presentation.trackingStatus = {
			kind: "tracked",
			distance: OUTDOOR_LANDBLOCK_WORLD_SIZE + 1,
		};
		lifecycle.update(
			[
				entityFacts(12, {
					ownedByPlayer: true,
					location: { kind: "equipped", wearerGuid: 1, mask: null },
				}),
			],
			[],
		);
		expect(selection.selectInspectedItem(12)).toBe(true);
		lifecycle.update([entityFacts(12)], []);
		expect(selection.readSelectableItem(12)).toBeNull();
		expect(selection.selectInspectedItem(12)).toBe(false);
		presentation.trackingStatus = {
			kind: "tracked",
			distance: OUTDOOR_LANDBLOCK_WORLD_SIZE,
		};
		expect(selection.selectInspectedItem(12)).toBe(true);
		selection.destroy();
	});

	it("admits unplaced partner trade offers only while the trade includes them", () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => null,
		});
		const offer = entityFacts(12, {
			ownedByPlayer: false,
			worldContainerContent: false,
			scenePlacement: "unavailable",
		});
		lifecycle.update([offer], []);
		expect(selection.readSelectableItem(12)).toBeNull();
		expect(selection.selectInspectedItem(12)).toBe(false);

		lifecycle.partnerTradeItems = [12];
		expect(selection.readSelectableItem(12)).toEqual(offer);
		selection.selectContentsItem(12, "select");
		expect(selection.selectedGuid()).toBe(12);
		selection.select(7);
		expect(selection.selectInspectedItem(12)).toBe(true);
		expect(selection.selectedGuid()).toBe(12);

		lifecycle.partnerTradeItems = null;
		expect(selection.readSelectableItem(12)).toBeNull();
		selection.select(7);
		expect(selection.selectInspectedItem(12)).toBe(false);
		expect(selection.selectedGuid()).toBe(7);
		selection.destroy();
	});

	it("selects and retains active vendor offers outside the entity mirror until stock retires them", () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => null,
		});
		const offerGuid = 5001;
		selection.selectContentsItem(offerGuid, "select");
		expect(selection.selectedGuid()).toBeNull();

		lifecycle.vendorOfferGuids = [offerGuid, 5002];
		selection.selectContentsItem(offerGuid, "select");
		expect(selection.selectedGuid()).toBe(offerGuid);

		// Entity deltas must not drop a selected vendor offer that has no entity-mirror record.
		lifecycle.update([entityFacts(7)], []);
		expect(selection.selectedGuid()).toBe(offerGuid);

		// Replacing vendor stock without the offer clears selection.
		lifecycle.vendorOfferGuids = [5002];
		lifecycle.emit({ type: "vendor-snapshot", vendor: null });
		expect(selection.selectedGuid()).toBeNull();

		// Closing the vendor snapshot clears a retained offer selection.
		lifecycle.vendorOfferGuids = [5002];
		selection.selectContentsItem(5002, "select");
		expect(selection.selectedGuid()).toBe(5002);
		lifecycle.vendorOfferGuids = null;
		lifecycle.emit({ type: "vendor-snapshot", vendor: null });
		expect(selection.selectedGuid()).toBeNull();

		// Local UI close clears only when the active selection is one of the retired offers.
		lifecycle.vendorOfferGuids = [offerGuid, 5002];
		selection.selectContentsItem(offerGuid, "select");
		selection.clearIfSelected(new Set([5002]));
		expect(selection.selectedGuid()).toBe(offerGuid);
		selection.clearIfSelected(new Set([offerGuid, 5002]));
		expect(selection.selectedGuid()).toBeNull();
		selection.destroy();
	});

	it.each([
		"removed",
		"unplaced",
		"pending-description",
		"recovery",
		"destroyed",
	] as const)(
		"rechecks inspection selection after %s without replacing another selection",
		(reason) => {
			const lifecycle = new FakeLifecycle();
			const selection = new ClientEntitySelection({
				lifecycle,
				presentation: () => null,
			});
			selection.select(7);
			expect(selection.readSelectableItem(12)?.guid).toBe(12);
			switch (reason) {
				case "removed":
					lifecycle.update([], [12]);
					break;
				case "unplaced":
					lifecycle.update(
						[entityFacts(12, { scenePlacement: "unavailable" })],
						[],
					);
					break;
				case "pending-description":
					lifecycle.update(
						[
							entityFacts(12, {
								ownedByPlayer: true,
								location: { kind: "equipped", wearerGuid: 1, mask: null },
								description: { kind: "pending" },
							}),
						],
						[],
					);
					break;
				case "recovery":
					lifecycle.entities.awaitSnapshot();
					break;
				case "destroyed":
					selection.destroy();
					break;
			}
			expect(selection.readSelectableItem(12)).toBeNull();
			expect(selection.selectInspectedItem(12)).toBe(false);
			expect(selection.selectedGuid()).toBe(7);
			selection.destroy();
		},
	);

	it("acquires known roster identities and leaves unknown or unplaced targets unchanged", () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => null,
		});
		selection.selectKnownEntity(7);
		expect(selection.selectedGuid()).toBe(7);
		selection.selectKnownEntity(999);
		expect(selection.selectedGuid()).toBe(7);
		lifecycle.update(
			[
				{ ...entityFacts(8), description: { kind: "pending" } },
				{ ...entityFacts(9), scenePlacement: "unavailable" },
			],
			[],
		);
		selection.selectKnownEntity(8);
		selection.selectKnownEntity(9);
		expect(selection.selectedGuid()).toBe(7);
		selection.selectKnownEntity(1);
		expect(selection.selectedGuid()).toBe(1);
		selection.destroy();
	});

	it("uses the existing retention distance when acquiring known roster targets", () => {
		const lifecycle = new FakeLifecycle();
		const presentation = new FakePresentation();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => presentation,
		});
		selection.selectKnownEntity(7);
		presentation.trackingStatus = {
			kind: "tracked",
			distance: OUTDOOR_LANDBLOCK_WORLD_SIZE + 1,
		};
		selection.selectKnownEntity(8);
		expect(selection.selectedGuid()).toBe(7);
		presentation.trackingStatus = {
			kind: "tracked",
			distance: OUTDOOR_LANDBLOCK_WORLD_SIZE,
		};
		selection.selectKnownEntity(8);
		expect(selection.selectedGuid()).toBe(8);
		selection.destroy();
	});

	it("unavailable roster clicks supersede pending acquisition without clearing the target", () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => null,
		});
		selection.select(7);
		const pending = selection.beginAcquisition("external");
		selection.selectKnownEntity(999);
		selection.commitAcquisition(pending, 8);
		expect(selection.selectedGuid()).toBe(7);
		lifecycle.entities.awaitSnapshot();
		selection.selectKnownEntity(8);
		expect(selection.selectedGuid()).toBe(7);
		selection.destroy();
		selection.selectKnownEntity(8);
		expect(selection.selectedGuid()).toBe(7);
	});

	it("remembers the latest eligible recipient through intervening selections and clear", () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => null,
		});
		lifecycle.update(
			[
				entityFacts(7, { canReceiveGive: true }),
				entityFacts(8, { canReceiveGive: true }),
				entityFacts(9, { targeting: "creature" }),
			],
			[],
		);
		expect(selection.lastGiveRecipientGuid()).toBeNull();
		selection.select(7);
		for (const guid of [12, 4, 9, null]) {
			selection.select(guid);
			expect(selection.lastGiveRecipientGuid()).toBe(7);
		}
		selection.select(8);
		selection.select(8);
		expect(selection.lastGiveRecipientGuid()).toBe(8);
		selection.destroy();
	});

	it.each(["removed", "ineligible", "leaving-world"] as const)(
		"retires the remembered recipient on %s without reverting to an older target",
		(reason) => {
			const lifecycle = new FakeLifecycle();
			const selection = new ClientEntitySelection({
				lifecycle,
				presentation: () => null,
			});
			lifecycle.update(
				[
					entityFacts(7, { canReceiveGive: true }),
					entityFacts(8, { canReceiveGive: true }),
				],
				[],
			);
			selection.select(7);
			selection.select(8);
			selection.select(12);
			if (reason === "removed") lifecycle.update([], [8]);
			else if (reason === "ineligible") lifecycle.update([entityFacts(8)], []);
			else
				lifecycle.emit({
					type: "lifecycle",
					lifecycle: {
						kind: "portal-space",
						worldGeneration: 2,
						cause: "teleport",
					},
				});
			expect(selection.lastGiveRecipientGuid()).toBeNull();
			selection.destroy();
		},
	);

	it("refreshes recipient memory on explicit reselection after eligibility changes", () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => null,
		});
		selection.select(7);
		lifecycle.update([entityFacts(7, { canReceiveGive: true })], []);
		expect(selection.lastGiveRecipientGuid()).toBeNull();
		selection.select(7);
		expect(selection.lastGiveRecipientGuid()).toBe(7);
		selection.destroy();
	});

	it("correlates acquisition and publishes one exact winner", async () => {
		const lifecycle = new FakeLifecycle();
		const presentation = new FakePresentation();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => presentation,
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => presentation,
			selection,
			onSelectionSubmissionFailed: (error) => {
				throw error;
			},
		});
		const changes: Array<number | null> = [];
		selection.subscribe((guid) => changes.push(guid));

		pointer.acquireViewportPoint(40, 20);
		await Promise.resolve();
		expect(lifecycle.requests).toHaveLength(1);
		lifecycle.emit(available(lifecycle.requests[0]!.sequence, [8, 4]));

		expect(selection.selectedGuid()).toBe(4);
		expect(changes).toEqual([4]);
		expect(presentation.refinedCandidates).toEqual([[8, 4]]);
		pointer.destroy();
		selection.destroy();
	});

	it.each(["hit", "empty", "unavailable", "superseded", "reentrant"] as const)(
		"viewport action commits selection before acting and handles %s",
		(outcome) => {
			const lifecycle = new FakeLifecycle();
			const presentation = new FakePresentation();
			const selection = new ClientEntitySelection({
				lifecycle,
				presentation: () => presentation,
			});
			const pointer = new ClientPointerSelectionController({
				lifecycle,
				presentation: () => presentation,
				selection,
				onSelectionSubmissionFailed: (error) => {
					throw error;
				},
			});
			selection.select(77);
			const actions: { picked: number; selected: number | null }[] = [];
			if (outcome === "reentrant")
				selection.subscribe((guid) => {
					if (guid === 4) selection.select(8);
				});
			pointer.acquireViewportPoint(40, 20, (picked) => {
				actions.push({ picked, selected: selection.selectedGuid() });
			});
			const request = lifecycle.requests.at(-1);
			if (request === undefined)
				throw new Error("Expected viewport pick request");
			if (outcome === "superseded") selection.beginAcquisition("external");
			if (outcome === "unavailable") {
				lifecycle.emit({
					type: "entity-selection-query-result",
					result: {
						status: "unavailable",
						sequence: request.sequence,
						reason: "stale-camera",
					},
				});
			} else
				lifecycle.emit(
					available(request.sequence, outcome === "empty" ? [] : [4]),
				);
			expect(actions).toEqual(
				outcome === "hit" ? [{ picked: 4, selected: 4 }] : [],
			);
			const expectedSelection =
				outcome === "hit"
					? 4
					: outcome === "empty"
						? null
						: outcome === "reentrant"
							? 8
							: 77;
			expect(selection.selectedGuid()).toBe(expectedSelection);
			pointer.destroy();
			selection.destroy();
		},
	);

	it("resolves interaction targets without changing selection and discards cancelled picks", () => {
		const lifecycle = new FakeLifecycle();
		const presentation = new FakePresentation();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => presentation,
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => presentation,
			selection,
			onSelectionSubmissionFailed: (error) => {
				throw error;
			},
		});
		selection.select(77);
		let current = true;
		const targets: Array<number | null> = [];
		const destination = {
			isCurrent: () => current,
			commit: (result: ClientViewportTargetResult) => {
				if (result.kind !== "unavailable")
					targets.push(result.kind === "entity" ? result.guid : null);
			},
		};
		const reply = () => {
			const request = lifecycle.requests.at(-1);
			if (request === undefined) throw new Error("Expected pick request");
			lifecycle.emit(available(request.sequence, [8, 4]));
		};
		pointer.acquireTarget(40, 20, destination);
		reply();
		expect(targets).toEqual([4]);
		expect(selection.selectedGuid()).toBe(77);
		pointer.acquireTarget(40, 20, destination);
		current = false;
		reply();
		expect(targets).toEqual([4]);
		expect(presentation.refinedCandidates).toHaveLength(1);
		pointer.destroy();
		selection.destroy();
	});

	it("completes unavailable and superseded interaction picks without selecting", async () => {
		const lifecycle = new FakeLifecycle();
		const presentation = new FakePresentation();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => presentation,
		});
		selection.select(77);
		const results: ClientViewportTargetResult[] = [];
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => presentation,
			selection,
			onSelectionSubmissionFailed: () => {
				throw new Error("Interaction owns its failure notice");
			},
		});
		const destination = {
			isCurrent: () => true,
			commit: (result: ClientViewportTargetResult) => results.push(result),
		};
		pointer.acquireTarget(1, 2, destination);
		pointer.acquireTarget(3, 4, destination);
		expect(results).toEqual([
			{ kind: "unavailable", reason: "World picking was superseded." },
		]);
		const request = lifecycle.requests.at(-1);
		if (request === undefined) throw new Error("Expected query");
		lifecycle.emit({
			type: "entity-selection-query-result",
			result: {
				sequence: request.sequence,
				status: "unavailable",
				reason: "collision-coordinator-unavailable",
			},
		});
		expect(results.at(-1)?.kind).toBe("unavailable");
		lifecycle.rejectNext = true;
		pointer.acquireTarget(1, 2, destination);
		await Promise.resolve();
		expect(results.at(-1)).toEqual({
			kind: "unavailable",
			reason: "Error: host offline",
		});
		expect(selection.selectedGuid()).toBe(77);
		pointer.destroy();
		selection.destroy();
	});

	it("invalidates an older viewport result when minimap selection wins", async () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => new FakePresentation(),
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => new FakePresentation(),
			selection,
			onSelectionSubmissionFailed: (error) => {
				throw error;
			},
		});

		pointer.acquireViewportPoint(1, 2);
		await Promise.resolve();
		const oldSequence = lifecycle.requests[0]!.sequence;
		selection.select(77);
		lifecycle.emit(available(oldSequence, [4]));

		expect(selection.selectedGuid()).toBe(77);
		pointer.destroy();
		selection.destroy();
	});

	it("preserves selection on unavailable and failed submissions", async () => {
		const lifecycle = new FakeLifecycle();
		const failures: unknown[] = [];
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => new FakePresentation(),
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => new FakePresentation(),
			selection,
			onSelectionSubmissionFailed: (error) => failures.push(error),
		});
		selection.select(12);

		pointer.acquireViewportPoint(1, 2);
		await Promise.resolve();
		lifecycle.emit({
			result: {
				reason: "collision-coordinator-unavailable",
				sequence: lifecycle.requests[0]!.sequence,
				status: "unavailable",
			},
			type: "entity-selection-query-result",
		});
		lifecycle.rejectNext = true;
		pointer.acquireViewportPoint(1, 2);
		await Promise.resolve();

		expect(selection.selectedGuid()).toBe(12);
		expect(failures).toEqual([expect.any(Error)]);
		pointer.destroy();
		selection.destroy();
	});

	it("backpressures hover sampling and publishes exact hover without selecting", async () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => new FakePresentation(),
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => new FakePresentation(),
			selection,
			onSelectionSubmissionFailed: (error) => {
				throw error;
			},
		});
		const hoverChanges: Array<number | null> = [];
		pointer.subscribeHovered((guid) => hoverChanges.push(guid));

		pointer.acquireViewportHover(1, 2);
		pointer.acquireViewportHover(3, 4);
		await Promise.resolve();
		expect(lifecycle.requests).toHaveLength(1);
		lifecycle.emit(available(lifecycle.requests[0]!.sequence, [8, 4]));

		expect(pointer.hoveredGuid()).toBe(4);
		expect(selection.selectedGuid()).toBeNull();
		expect(hoverChanges).toEqual([4]);

		pointer.acquireViewportHover(3, 4);
		await Promise.resolve();
		expect(lifecycle.requests).toHaveLength(2);
		lifecycle.emit(available(lifecycle.requests[1]!.sequence, []));
		expect(pointer.hoveredGuid()).toBeNull();
		expect(hoverChanges).toEqual([4, null]);
		pointer.acquireViewportHover(3, 4);
		await Promise.resolve();
		lifecycle.emit(available(lifecycle.requests[2]!.sequence, [8]));
		expect(pointer.hoveredGuid()).toBe(8);
		pointer.acquireViewportHover(3, 4);
		await Promise.resolve();
		pointer.clearViewportHover();
		lifecycle.emit(available(lifecycle.requests[3]!.sequence, [8]));
		expect(pointer.hoveredGuid()).toBeNull();
		expect(selection.selectedGuid()).toBeNull();
		expect(hoverChanges).toEqual([4, null, 8, null]);
		pointer.destroy();
		selection.destroy();
	});

	it("routes interleaved hover and click results only to their own identities", async () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => new FakePresentation(),
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => new FakePresentation(),
			selection,
			onSelectionSubmissionFailed: (error) => {
				throw error;
			},
		});

		pointer.acquireViewportHover(1, 2);
		pointer.acquireViewportPoint(3, 4);
		await Promise.resolve();
		const hoverSequence = lifecycle.requests[0]!.sequence;
		const clickSequence = lifecycle.requests[1]!.sequence;
		lifecycle.emit(available(clickSequence, [7]));
		lifecycle.emit(available(hoverSequence, [9]));

		expect(selection.selectedGuid()).toBe(7);
		expect(pointer.hoveredGuid()).toBe(9);
		pointer.acquireViewportHover(5, 6);
		await Promise.resolve();
		lifecycle.emit(available(hoverSequence, [3]));
		expect(pointer.hoveredGuid()).toBe(9);
		expect(selection.selectedGuid()).toBe(7);
		lifecycle.emit(available(lifecycle.requests[2]!.sequence, [5]));
		expect(pointer.hoveredGuid()).toBe(5);
		expect(selection.selectedGuid()).toBe(7);
		pointer.destroy();
		selection.destroy();
	});

	it("clears an unavailable hover without changing selection", async () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => new FakePresentation(),
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => new FakePresentation(),
			selection,
			onSelectionSubmissionFailed: (error) => {
				throw error;
			},
		});
		selection.select(12);
		pointer.acquireViewportHover(1, 2);
		await Promise.resolve();
		lifecycle.emit(available(lifecycle.requests[0]!.sequence, [4]));
		pointer.acquireViewportHover(1, 2);
		await Promise.resolve();
		lifecycle.emit({
			result: {
				reason: "collision-coordinator-unavailable",
				sequence: lifecycle.requests[1]!.sequence,
				status: "unavailable",
			},
			type: "entity-selection-query-result",
		});

		expect(pointer.hoveredGuid()).toBeNull();
		expect(selection.selectedGuid()).toBe(12);
		pointer.destroy();
		selection.destroy();
	});

	it("clears on semantic removal without cancelling an independent click", async () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => new FakePresentation(),
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => new FakePresentation(),
			selection,
			onSelectionSubmissionFailed: (error) => {
				throw error;
			},
		});
		selection.select(12);
		pointer.acquireViewportPoint(1, 2);
		await Promise.resolve();
		const pendingClickSequence = lifecycle.requests[0]!.sequence;
		lifecycle.emit({
			event: { generation: 3, guid: 9, kind: "removed" },
			type: "dynamic",
		});
		expect(selection.selectedGuid()).toBe(12);
		lifecycle.update([], [12]);
		expect(selection.selectedGuid()).toBeNull();
		lifecycle.emit(available(pendingClickSequence, [9]));
		expect(selection.selectedGuid()).toBe(9);
		pointer.destroy();
		selection.destroy();
	});

	it("clears hover when its entity is authoritatively removed", async () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => new FakePresentation(),
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => new FakePresentation(),
			selection,
			onSelectionSubmissionFailed: (error) => {
				throw error;
			},
		});
		pointer.acquireViewportHover(1, 2);
		await Promise.resolve();
		lifecycle.emit(available(lifecycle.requests[0]!.sequence, [12]));
		lifecycle.emit({
			event: { generation: 3, guid: 12, kind: "removed" },
			type: "dynamic",
		});

		expect(pointer.hoveredGuid()).toBeNull();
		pointer.destroy();
		selection.destroy();
	});

	it("keeps semantic selection through frontend eviction while independent queries complete", async () => {
		const lifecycle = new FakeLifecycle();
		const presentation = new FakePresentation();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => presentation,
		});
		const pointer = new ClientPointerSelectionController({
			lifecycle,
			presentation: () => presentation,
			selection,
			onSelectionSubmissionFailed: (error) => {
				throw error;
			},
		});
		selection.select(12);
		pointer.acquireViewportHover(1, 2);
		await Promise.resolve();
		lifecycle.emit(available(lifecycle.requests[0]!.sequence, [12]));
		pointer.acquireViewportHover(1, 2);
		pointer.acquireViewportPoint(3, 4);
		await Promise.resolve();
		const pendingHoverSequence = lifecycle.requests[1]!.sequence;
		const pendingClickSequence = lifecycle.requests[2]!.sequence;
		presentation.trackingStatus = { kind: "frontend-evicted" };

		selection.maintainSelection();
		expect(selection.selectedGuid()).toBe(12);
		lifecycle.emit(available(pendingHoverSequence, [9]));
		lifecycle.emit(available(pendingClickSequence, [9]));

		expect(selection.selectedGuid()).toBe(9);
		expect(pointer.hoveredGuid()).toBe(9);
		pointer.destroy();
		selection.destroy();
	});

	it.each(["render-first", "facts-first"])(
		"preserves pickup selection with %s delivery",
		(order) => {
			const lifecycle = new FakeLifecycle();
			const presentation = new FakePresentation();
			const selection = new ClientEntitySelection({
				lifecycle,
				presentation: () => presentation,
			});
			selection.select(12);
			const facts = () =>
				lifecycle.update(
					[
						entityFacts(12, {
							ownedByPlayer: true,
							scenePlacement: "unavailable",
							location: {
								kind: "contained",
								parentGuid: 1,
								slot: { kind: "item", index: 0 },
							},
						}),
					],
					[],
				);
			const render = () => {
				lifecycle.emit({
					type: "dynamic",
					event: { kind: "removed", guid: 12, generation: 3 },
				});
				presentation.trackingStatus = { kind: "frontend-evicted" };
				selection.maintainSelection();
			};
			if (order === "render-first") {
				render();
				facts();
			} else {
				facts();
				render();
			}
			expect(selection.selectedGuid()).toBe(12);
			lifecycle.update([], [12]);
			expect(selection.selectedGuid()).toBeNull();
			selection.destroy();
		},
	);

	it.each(["contained", "equipped"] as const)(
		"preserves a selected %s item through separately delivered drop updates",
		(origin) => {
			const lifecycle = new FakeLifecycle();
			const presentation = new FakePresentation();
			const selection = new ClientEntitySelection({
				lifecycle,
				presentation: () => presentation,
			});
			lifecycle.update(
				[
					entityFacts(12, {
						ownedByPlayer: true,
						scenePlacement: "unavailable",
						location:
							origin === "contained"
								? {
										kind: "contained",
										parentGuid: 1,
										slot: { kind: "item", index: 0 },
									}
								: { kind: "equipped", wearerGuid: 1, mask: null },
					}),
				],
				[],
			);
			const changes: Array<number | null> = [];
			selection.subscribe((guid) => changes.push(guid));
			selection.selectContentsItem(12, "toggle");
			lifecycle.update(
				[entityFacts(12, { scenePlacement: "unavailable" })],
				[],
			);
			presentation.trackingStatus = { kind: "frontend-evicted" };
			selection.maintainSelection();
			expect(selection.selectedGuid()).toBe(12);
			lifecycle.update([entityFacts(12, { canPickUp: true })], []);
			expect(selection.selectedGuid()).toBe(12);
			expect(changes).toEqual([12]);
			presentation.trackingStatus = {
				kind: "tracked",
				distance: OUTDOOR_LANDBLOCK_WORLD_SIZE * 2,
			};
			selection.maintainSelection();
			expect(selection.selectedGuid()).toBeNull();
			selection.destroy();
		},
	);

	it("checks inventory acquisition against current hydration and recovery", () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => null,
		});
		const owned = entityFacts(12, {
			ownedByPlayer: true,
			scenePlacement: "unavailable",
			location: { kind: "contained", parentGuid: 1, slot: { kind: "pending" } },
		});
		lifecycle.update([{ ...owned, description: { kind: "pending" } }], []);
		selection.selectContentsItem(12, "toggle");
		expect(selection.selectedGuid()).toBeNull();
		lifecycle.update([owned], []);
		selection.selectContentsItem(12, "select");
		expect(selection.selectedGuid()).toBe(12);
		selection.selectContentsItem(12, "select");
		expect(selection.selectedGuid()).toBe(12);
		selection.selectContentsItem(12, "toggle");
		expect(selection.selectedGuid()).toBeNull();
		selection.selectContentsItem(12, "toggle");
		expect(selection.selectedGuid()).toBe(12);
		lifecycle.entities.awaitSnapshot();
		lifecycle.emit({ type: "resyncing" });
		selection.maintainSelection();
		selection.selectContentsItem(7, "toggle");
		expect(selection.selectedGuid()).toBe(12);
		selection.destroy();
	});

	it("preserves selection across equipment, reordering, and a drop placement gap", () => {
		const lifecycle = new FakeLifecycle();
		const presentation = new FakePresentation();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => presentation,
		});
		presentation.trackingStatus = {
			kind: "tracked",
			distance: OUTDOOR_LANDBLOCK_WORLD_SIZE * 2,
		};
		lifecycle.update(
			[
				entityFacts(12, {
					ownedByPlayer: true,
					scenePlacement: "unavailable",
					location: {
						kind: "contained",
						parentGuid: 1,
						slot: { kind: "item", index: 0 },
					},
				}),
			],
			[],
		);
		selection.selectContentsItem(12, "toggle");
		lifecycle.update(
			[
				entityFacts(12, {
					ownedByPlayer: true,
					scenePlacement: "available",
					location: { kind: "equipped", wearerGuid: 1, mask: null },
				}),
			],
			[],
		);
		selection.maintainSelection();
		expect(selection.selectedGuid()).toBe(12);
		lifecycle.update(
			[
				entityFacts(12, {
					ownedByPlayer: true,
					scenePlacement: "unavailable",
					location: {
						kind: "contained",
						parentGuid: 1,
						slot: { kind: "item", index: 3 },
					},
				}),
			],
			[],
		);
		expect(selection.selectedGuid()).toBe(12);
		lifecycle.update([entityFacts(12, { scenePlacement: "unavailable" })], []);
		expect(selection.selectedGuid()).toBe(12);
		presentation.trackingStatus = {
			kind: "tracked",
			distance: OUTDOOR_LANDBLOCK_WORLD_SIZE / 2,
		};
		lifecycle.update([entityFacts(12)], []);
		expect(selection.selectedGuid()).toBe(12);
		lifecycle.update([], [12]);
		expect(selection.selectedGuid()).toBeNull();
		selection.destroy();
	});

	it("supersedes unchanged selections and retires acquisition tokens during recovery", () => {
		const lifecycle = new FakeLifecycle();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => null,
		});
		selection.select(12);
		const pending = selection.beginAcquisition("external");
		selection.select(12);
		selection.commitAcquisition(pending, 7);
		expect(selection.selectedGuid()).toBe(12);
		const recovering = selection.beginAcquisition("cycle");
		lifecycle.emit({ type: "resyncing" });
		selection.commitAcquisition(recovering, 7);
		expect(selection.selectedGuid()).toBe(12);
		selection.destroy();
	});

	it("applies the one-landblock range leash without treating transient gaps as eviction", () => {
		const lifecycle = new FakeLifecycle();
		const presentation = new FakePresentation();
		const selection = new ClientEntitySelection({
			lifecycle,
			presentation: () => presentation,
		});
		selection.select(12);
		presentation.trackingStatus = {
			distance: OUTDOOR_LANDBLOCK_WORLD_SIZE,
			kind: "tracked",
		};
		selection.maintainSelection();
		expect(selection.selectedGuid()).toBe(12);

		presentation.trackingStatus = { kind: "temporarily-unrealized" };
		selection.maintainSelection();
		expect(selection.selectedGuid()).toBe(12);

		presentation.trackingStatus = {
			distance: OUTDOOR_LANDBLOCK_WORLD_SIZE + 0.01,
			kind: "tracked",
		};
		selection.maintainSelection();
		expect(selection.selectedGuid()).toBeNull();
		selection.destroy();
	});
});

class FakeLifecycle implements ClientEntitySelectionLifecyclePort {
	readonly entities = new ClientEntityMirror();
	partnerTradeItems: readonly number[] | null = null;
	vendorOfferGuids: readonly number[] | null = null;
	tradeSnapshot() {
		return {
			trade:
				this.partnerTradeItems === null
					? null
					: { partner_side: { items: this.partnerTradeItems } },
		};
	}
	vendorSnapshot() {
		return this.vendorOfferGuids === null
			? null
			: { offers: this.vendorOfferGuids.map((guid) => ({ guid })) };
	}
	constructor() {
		this.entities.commit(
			this.entities.prepareSnapshot(
				{
					projectileSupply: { kind: "not-applicable" },
					player: {
						pyrealBalance: null,
						burden: null,
						aetheriaActivation: null,
					},
					worldContainer: { kind: "closed" },
					entities: [1, 4, 7, 8, 9, 12, 77].map((guid) => entityFacts(guid)),
				},
				1,
			),
		);
	}
	update(upserts: ClientEntityFacts[], removed: number[]): void {
		const delta = {
			projectileSupply: null,
			player: null,
			worldContainer: null,
			upserts,
			removed,
		};
		const prepared = this.entities.prepareDelta(delta);
		if (prepared === null) throw new Error("Fixture requires current state.");
		this.entities.commit(prepared);
		this.emit({ type: "entities", delta });
	}
	readonly requests: ClientEntitySelectionQueryRequest[] = [];
	readonly #listeners = new Set<(event: ClientLifecycleSessionEvent) => void>();
	rejectNext = false;

	async queryEntitySelectionCandidates(
		request: ClientEntitySelectionQueryRequest,
	): Promise<void> {
		this.requests.push(request);
		if (this.rejectNext) {
			this.rejectNext = false;
			throw new Error("host offline");
		}
	}

	subscribe(
		listener: (event: ClientLifecycleSessionEvent) => void,
	): () => void {
		this.#listeners.add(listener);
		return () => this.#listeners.delete(listener);
	}

	emit(event: ClientLifecycleSessionEvent): void {
		for (const listener of this.#listeners) listener(event);
	}
}

class FakePresentation
	implements
		ClientEntitySelectionPresentationPort,
		ClientPointerSelectionPresentationPort
{
	readonly refinedCandidates: number[][] = [];
	trackingStatus: ClientSelectedEntityTrackingStatus = {
		distance: 1,
		kind: "tracked",
	};

	samplePresentedCameraRay() {
		return {
			query: {
				anchor: 0x0100_ffff,
				camera: {
					cameraGeneration: 1,
					entityGeneration: 2,
					playerGuid: 3,
				},
				direction: [0, 0, 1] as const,
				previousCell: null,
				start: landblockVector3([0, 0, 0]),
			},
			refinement: {
				direction: new Vec3(0, 0, 1),
				start: Vec3.zero(),
			},
		};
	}

	refineEntitySelection(_ray: unknown, candidateGuids: readonly number[]) {
		this.refinedCandidates.push([...candidateGuids]);
		const selectedGuid =
			candidateGuids.length === 0 ? null : Math.min(...candidateGuids);
		return {
			distance: selectedGuid === null ? null : 1,
			selectedGuid,
		};
	}

	selectedEntityTrackingStatus() {
		return this.trackingStatus;
	}
}

function available(
	sequence: number,
	candidateGuids: readonly number[],
): ClientLifecycleSessionEvent {
	return {
		result: {
			candidateGuids: [...candidateGuids],
			sequence,
			staticLimitDistance: 30,
			status: "available",
		},
		type: "entity-selection-query-result",
	};
}
