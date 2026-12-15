import { afterEach, describe, expect, it, vi } from "vitest";
import { entityFacts } from "../world/entity-mirror.test-support";
import { EQUIPMENT_SLOTS } from "./inventory-equipment";
import { ClientItemDrag, type ItemDragSession } from "./item-drag";
import { CLIENT_TUNING } from "../settings/tuning";

class FakeDOMElement {
	tagName = "div";
	dataset: Record<string, string> = {};
	hidden = false;
	isConnected = true;
	attributes: Record<string, string> = {};
	children: FakeDOMElement[] = [];
	parent: FakeDOMElement | null = null;
	className = "";
	popover = "";
	textContent = "";
	scrollTop = 0;
	style: Record<string, string> = {};
	readonly #listeners = new Map<string, Set<(event: unknown) => void>>();
	readonly #matcher?: (selector: string, el: FakeDOMElement) => boolean;

	constructor(
		tagName = "div",
		matcher?: (selector: string, el: FakeDOMElement) => boolean,
	) {
		this.tagName = tagName;
		this.#matcher = matcher;
	}

	closest(selector: string): FakeDOMElement | null {
		if (this.matches(selector)) return this;
		return this.parent?.closest(selector) ?? null;
	}

	matches(selector: string): boolean {
		return this.#matcher ? this.#matcher(selector, this) : false;
	}

	querySelector(selector: string): FakeDOMElement | null {
		return this.querySelectorAll(selector)[0] ?? null;
	}

	querySelectorAll(selector: string): FakeDOMElement[] {
		const results: FakeDOMElement[] = [];
		const walk = (node: FakeDOMElement) => {
			for (const child of node.children) {
				if (child.matches(selector)) results.push(child);
				walk(child);
			}
		};
		walk(this);
		return results;
	}

	contains(node: unknown): boolean {
		if (node === this) return true;
		return this.children.some((child) => child.contains(node));
	}

	append(...nodes: FakeDOMElement[]): void {
		for (const node of nodes) {
			node.parent = this;
			this.children.push(node);
		}
	}

	replaceChildren(): void {}

	remove(): void {
		if (this.parent !== null) {
			this.parent.children = this.parent.children.filter((c) => c !== this);
			this.parent = null;
		}
	}

	showPopover(): void {}
	hidePopover(): void {}

	getAttribute(name: string): string | null {
		return this.attributes[name] ?? null;
	}

	setAttribute(name: string, value: string): void {
		this.attributes[name] = value;
	}

	hasAttribute(name: string): boolean {
		return name in this.attributes;
	}

	addEventListener(
		type: string,
		listener: (event: unknown) => void,
		options?: { signal?: AbortSignal; capture?: boolean },
	): void {
		let set = this.#listeners.get(type);
		if (!set) {
			set = new Set();
			this.#listeners.set(type, set);
		}
		set.add(listener);
		options?.signal?.addEventListener("abort", () => set.delete(listener), {
			once: true,
		});
	}

	getBoundingClientRect(): {
		top: number;
		bottom: number;
		width: number;
		height: number;
	} {
		return { top: 0, bottom: 100, width: 32, height: 32 };
	}

	dispatch(type: string, event: unknown): void {
		for (const fn of this.#listeners.get(type) ?? []) fn(event);
	}
}

function makeFakeElement(
	tagName = "div",
	matcher?: (selector: string, el: FakeDOMElement) => boolean,
): FakeDOMElement {
	return new FakeDOMElement(tagName, matcher);
}

function dispatchFake(
	target: FakeDOMElement,
	type: string,
	event: unknown,
): void {
	target.dispatch(type, event);
}

function stubDragEnvironment() {
	const windowListeners = new Map<string, Set<(event: unknown) => void>>();
	const fakeWindow = {
		addEventListener(
			type: string,
			listener: (event: unknown) => void,
			options?: { signal?: AbortSignal },
		) {
			let set = windowListeners.get(type);
			if (!set) {
				set = new Set();
				windowListeners.set(type, set);
			}
			set.add(listener);
			options?.signal?.addEventListener("abort", () => set.delete(listener), {
				once: true,
			});
		},
	};
	let currentHit: FakeDOMElement | null = null;
	vi.stubGlobal("window", fakeWindow);
	vi.stubGlobal("Element", FakeDOMElement);
	vi.stubGlobal("HTMLElement", FakeDOMElement);
	vi.stubGlobal("requestAnimationFrame", () => 1);
	vi.stubGlobal("cancelAnimationFrame", () => {});
	vi.stubGlobal("document", {
		createElement: (tag: string) =>
			makeFakeElement(tag, (s) => s.includes(".ui-drag-ghost")),
		elementFromPoint: () => currentHit,
	});
	return {
		emitWindow(type: string, event: unknown) {
			for (const fn of windowListeners.get(type) ?? []) fn(event);
		},
		setHit(element: FakeDOMElement | null) {
			currentHit = element;
		},
	};
}

afterEach(() => {
	vi.unstubAllGlobals();
	vi.useRealTimers();
});

describe("ClientItemDrag", () => {
	it("runs polling timer only during active dragging-item and retires dragging visuals on async release", () => {
		vi.useFakeTimers();

		const env = stubDragEnvironment();
		const root = makeFakeElement("div");
		const contentsRoot = makeFakeElement("div", (s) =>
			s.includes("[data-contents-root]"),
		);
		contentsRoot.dataset.contentsRoot = "1";
		const sourceCell = makeFakeElement(
			"button",
			(s, e) =>
				s.startsWith(".item-grid-cell") ||
				(s.includes("[data-inventory-drop]") && "inventoryDrop" in e.dataset),
		);
		sourceCell.dataset.itemGuid = "10";
		sourceCell.attributes["aria-label"] = "Health Potion";
		const targetCell = makeFakeElement(
			"button",
			(s, e) =>
				s.startsWith(".item-grid-cell") ||
				(s.includes("[data-inventory-drop]") && "inventoryDrop" in e.dataset),
		);
		targetCell.dataset.itemGuid = "11";
		contentsRoot.append(sourceCell, targetCell);
		root.append(contentsRoot);

		const listeners = new Set<(event: unknown) => void>();
		const previewRequests: number[] = [];
		const submitInventory = vi.fn().mockResolvedValue(undefined);
		const session: ItemDragSession = {
			state: () => ({ lifecycle: { kind: "in-world" } }) as never,
			entities: {
				read: () => ({
					kind: "current",
					level: {
						revision: 1,
						playerGuid: 1,
						worldContainer: { kind: "closed" },
						projectileSupply: { kind: "not-applicable" },
						player: {} as never,
						entities: new Map([
							[
								10,
								entityFacts(10, {
									ownedByPlayer: true,
									description: {
										kind: "known",
										name: "Health Potion",
										healthQuery: "ineligible",
										itemType: 0,
										hasAlternateEquipSide: false,
										builtInSpell: null,
										mapCategory: "other",
										objectFlags: 0,
										wcid: null,
										equipLocations: null,
										consumable: null,
										useCapability: "direct",
										cooldown: null,
										stackCount: null,
										structure: { current: null, max: null },
										icon: {
											base: null,
											overlay: null,
											underlay: null,
											uiEffects: 0,
										},
										equipmentCantrip: null,
									},
								}),
							],
							[11, entityFacts(11, { ownedByPlayer: true })],
						]),
					},
				}),
			},
			previewInventory: vi.fn(async (req) => {
				previewRequests.push(req.sequence);
			}),
			submitInventory,
			applyEquipmentSet: vi.fn(),
			subscribe: (listener) => {
				listeners.add(listener as (event: unknown) => void);
				return () => listeners.delete(listener as (event: unknown) => void);
			},
		};

		const drag = new ClientItemDrag(
			root as unknown as HTMLElement,
			session,
			() => ({ pending: false, sortMode: "native" }),
			() => {},
			{ read: () => null, bind: () => {}, transfer: () => {} },
			() => false,
			() => {},
			() => {},
			() => {},
			null,
			null,
			null,
			null,
			() => {},
		);

		// Idle: zero polling timers allocated.
		expect(vi.getTimerCount()).toBe(0);
		expect(drag.cancel()).toBe(false);

		// Press: still zero polling timers.
		dispatchFake(root, "pointerdown", {
			button: 0,
			isPrimary: true,
			pointerId: 1,
			clientX: 10,
			clientY: 10,
			target: sourceCell,
			stopPropagation: () => {},
		});
		expect(vi.getTimerCount()).toBe(0);

		// Cross threshold -> dragging-item starts polling timer and sets itemDragging.
		env.setHit(targetCell);
		env.emitWindow("pointermove", {
			pointerId: 1,
			clientX: 10 + CLIENT_TUNING.inventory.dragThresholdCssPixels + 5,
			clientY: 10,
			preventDefault: () => {},
			stopPropagation: () => {},
		});
		expect(vi.getTimerCount()).toBe(1);
		expect(root.dataset.itemDragging).toBe("true");
		expect(targetCell.dataset.inventoryDrop).toBe("pending");

		// Release over target -> awaiting-release stops polling timer and retires itemDragging,
		// while preserving targetCell pending highlight until preview resolves.
		env.emitWindow("pointerup", {
			pointerId: 1,
			clientX: 10 + CLIENT_TUNING.inventory.dragThresholdCssPixels + 5,
			clientY: 10,
			preventDefault: () => {},
			stopPropagation: () => {},
		});
		expect(vi.getTimerCount()).toBe(0);
		expect(root.dataset.itemDragging).toBeUndefined();
		expect(targetCell.dataset.inventoryDrop).toBe("pending");

		// Preview result completes awaiting-release -> idle, clearing highlights and submitting.
		const sequence = previewRequests.at(-1);
		for (const listener of listeners) {
			listener({
				type: "inventory-preview",
				result: { sequence, preview: { kind: "move" } },
			});
		}
		expect(targetCell.dataset.inventoryDrop).toBeUndefined();
		expect(submitInventory).toHaveBeenCalledOnce();

		drag.destroy();
		expect(vi.getTimerCount()).toBe(0);
	});

	it("allows dragging Main Pack onto the salvage queue", () => {
		const env = stubDragEnvironment();
		const root = makeFakeElement("div");
		const contentsRoot = makeFakeElement("div", (s) =>
			s.includes("[data-contents-root]"),
		);
		contentsRoot.dataset.contentsRoot = "1";
		const mainPackCell = makeFakeElement("button", (s) =>
			s.startsWith(".item-grid-cell"),
		);
		mainPackCell.dataset.itemGuid = "1";
		mainPackCell.attributes["aria-label"] = "Main Pack";
		const mainPackHeader = makeFakeElement("button", (s) =>
			s.includes(".contents-header"),
		);
		mainPackHeader.dataset.itemGuid = "1";
		mainPackHeader.attributes["aria-label"] = "Main Pack";
		contentsRoot.append(mainPackCell, mainPackHeader);
		const salvageQueue = makeFakeElement(
			"div",
			(s, e) =>
				s.includes("[data-salvage-queue]") ||
				(s.includes("[data-inventory-drop]") && "inventoryDrop" in e.dataset),
		);
		salvageQueue.attributes["data-salvage-queue"] = "";
		root.append(contentsRoot, salvageQueue);

		const salvage = {
			visible: true,
			acceptsDrop: vi.fn((guid: number) => guid === 1),
			add: vi.fn(),
			captureRemoval: vi.fn(() => null),
		};
		const session: ItemDragSession = {
			state: () => ({ lifecycle: { kind: "in-world" } }) as never,
			entities: {
				read: () => ({
					kind: "current",
					level: {
						revision: 1,
						playerGuid: 1,
						worldContainer: { kind: "closed" },
						projectileSupply: { kind: "not-applicable" },
						player: {} as never,
						entities: new Map([[1, entityFacts(1)]]),
					},
				}),
			},
			previewInventory: vi.fn().mockResolvedValue(undefined),
			submitInventory: vi.fn().mockResolvedValue(undefined),
			applyEquipmentSet: vi.fn(),
			subscribe: () => () => {},
		};

		const drag = new ClientItemDrag(
			root as unknown as HTMLElement,
			session,
			() => ({ pending: false, sortMode: "native" }),
			() => {},
			{ read: () => null, bind: () => {}, transfer: () => {} },
			() => false,
			() => {},
			() => {},
			() => {},
			null,
			salvage,
			null,
			null,
			() => {},
		);

		dispatchFake(root, "pointerdown", {
			button: 0,
			isPrimary: true,
			pointerId: 1,
			clientX: 10,
			clientY: 10,
			target: mainPackHeader,
			stopPropagation: () => {},
		});
		env.setHit(salvageQueue);
		env.emitWindow("pointermove", {
			pointerId: 1,
			clientX: 10 + CLIENT_TUNING.inventory.dragThresholdCssPixels + 5,
			clientY: 10,
			preventDefault: () => {},
			stopPropagation: () => {},
		});
		expect(salvageQueue.dataset.inventoryDrop).toBe("accepted");
		expect(salvage.acceptsDrop).toHaveBeenCalledWith(1);

		env.emitWindow("pointerup", {
			pointerId: 1,
			clientX: 10 + CLIENT_TUNING.inventory.dragThresholdCssPixels + 5,
			clientY: 10,
			preventDefault: () => {},
			stopPropagation: () => {},
		});
		expect(salvage.add).toHaveBeenCalledExactlyOnceWith(1);
		expect(salvageQueue.dataset.inventoryDrop).toBeUndefined();

		drag.destroy();
	});

	it("dims incompatible loadout slots during item drag and assigns accepted drops locally", () => {
		const env = stubDragEnvironment();
		const root = makeFakeElement("div");
		const contentsRoot = makeFakeElement("div", (s) =>
			s.includes("[data-contents-root]"),
		);
		contentsRoot.dataset.contentsRoot = "1";
		const sourceCell = makeFakeElement("button", (s) =>
			s.startsWith(".item-grid-cell"),
		);
		sourceCell.dataset.itemGuid = "10";
		sourceCell.attributes["aria-label"] = "Ruby Ring";
		contentsRoot.append(sourceCell);

		const loadoutContainer = makeFakeElement("div");
		const slotMask = (label: string) => {
			const found = EQUIPMENT_SLOTS.find((slot) => slot.label === label);
			if (found === undefined) throw new Error(`Missing slot ${label}`);
			return found.mask;
		};
		const ringSlotMask = slotMask("Left ring");
		const headSlotMask = slotMask("Head");
		const ringSlot = makeFakeElement(
			"button",
			(s, e) =>
				s.includes("[data-loadout-slot]") ||
				(s.includes("[data-inventory-drop]") && "inventoryDrop" in e.dataset) ||
				(s.includes("[data-inventory-dimmed]") &&
					"inventoryDimmed" in e.dataset),
		);
		ringSlot.dataset.loadoutSlot = String(ringSlotMask);
		const headSlot = makeFakeElement(
			"button",
			(s, e) =>
				s.includes("[data-loadout-slot]") ||
				(s.includes("[data-inventory-drop]") && "inventoryDrop" in e.dataset) ||
				(s.includes("[data-inventory-dimmed]") &&
					"inventoryDimmed" in e.dataset),
		);
		headSlot.dataset.loadoutSlot = String(headSlotMask);
		loadoutContainer.append(ringSlot, headSlot);
		root.append(contentsRoot, loadoutContainer);

		const submitInventory = vi.fn().mockResolvedValue(undefined);
		const reportNotice = vi.fn();
		const session: ItemDragSession = {
			state: () => ({ lifecycle: { kind: "in-world" } }) as never,
			entities: {
				read: () => ({
					kind: "current",
					level: {
						revision: 1,
						playerGuid: 1,
						worldContainer: { kind: "closed" },
						projectileSupply: { kind: "not-applicable" },
						player: {} as never,
						entities: new Map([[10, entityFacts(10, { ownedByPlayer: true })]]),
					},
				}),
			},
			previewInventory: vi.fn().mockResolvedValue(undefined),
			submitInventory,
			applyEquipmentSet: vi.fn(),
			subscribe: () => () => {},
		};

		const drag = new ClientItemDrag(
			root as unknown as HTMLElement,
			session,
			() => ({ pending: false, sortMode: "native" }),
			() => {},
			{ read: () => null, bind: () => {}, transfer: () => {} },
			() => false,
			() => {},
			() => {},
			reportNotice,
			null,
			null,
			null,
			null,
			() => {},
		);

		const assign = vi.fn();
		const unregister = drag.registerLoadoutDropTarget(
			loadoutContainer as unknown as HTMLElement,
			{
				accepts: (slot, item) => slot === ringSlotMask && item === 10,
				assign,
			},
		);

		dispatchFake(root, "pointerdown", {
			button: 0,
			isPrimary: true,
			pointerId: 1,
			clientX: 10,
			clientY: 10,
			target: sourceCell,
			stopPropagation: () => {},
		});
		env.setHit(ringSlot);
		env.emitWindow("pointermove", {
			pointerId: 1,
			clientX: 10 + CLIENT_TUNING.inventory.dragThresholdCssPixels + 5,
			clientY: 10,
			preventDefault: () => {},
			stopPropagation: () => {},
		});

		expect(ringSlot.dataset.inventoryDimmed).toBe("false");
		expect(headSlot.dataset.inventoryDimmed).toBe("true");
		expect(ringSlot.dataset.inventoryDrop).toBe("accepted");

		// Hovering incompatible slot marks rejected.
		env.setHit(headSlot);
		env.emitWindow("pointermove", {
			pointerId: 1,
			clientX: 10 + CLIENT_TUNING.inventory.dragThresholdCssPixels + 10,
			clientY: 10,
			preventDefault: () => {},
			stopPropagation: () => {},
		});
		expect(headSlot.dataset.inventoryDrop).toBe("rejected");

		// Dropping back on accepted ring slot assigns locally without server submit.
		env.setHit(ringSlot);
		env.emitWindow("pointerup", {
			pointerId: 1,
			clientX: 10 + CLIENT_TUNING.inventory.dragThresholdCssPixels + 5,
			clientY: 10,
			preventDefault: () => {},
			stopPropagation: () => {},
		});

		expect(assign).toHaveBeenCalledExactlyOnceWith(ringSlotMask, 10);
		expect(submitInventory).not.toHaveBeenCalled();
		expect(reportNotice).not.toHaveBeenCalled();
		expect(ringSlot.dataset.inventoryDimmed).toBeUndefined();
		expect(headSlot.dataset.inventoryDimmed).toBeUndefined();

		unregister();
		drag.destroy();
	});
});
