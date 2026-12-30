import {
	readClientBinding,
	replaceClientBinding,
} from "../../lib/input/client-keyboard-bindings";
import { describe, expect, it } from "vitest";
import {
	createClientKeyboardDefaults,
	clientKeyboardSettingsSchema,
} from "./input-settings";
import { ACTION_SLOT_INDICES } from "../hud/action-bar-contract";
import { ACTION_BAR_COMMANDS } from "../../lib/input/input-contract";
import {
	CLIENT_BINDING_GROUPS,
	CLIENT_BINDING_ROWS,
	captureClientBinding,
	conflictingClientBindings,
	replaceConflictingClientBindings,
	presentClientBinding,
} from "./binding-catalog";

const defaults = createClientKeyboardDefaults("windows");

function row(id: string) {
	const match = CLIENT_BINDING_ROWS.find((candidate) => candidate.id === id);
	if (match === undefined) throw new Error(`Missing binding row ${id}`);
	return match;
}

const ctrlDigitTwo = {
	key: "2",
	code: "Digit2",
	shiftKey: false,
	ctrlKey: true,
	altKey: false,
	metaKey: false,
};

describe("client binding catalog", () => {
	it("limits word deletion conflicts to the chat editor", () => {
		const deletion = row("client.chatDeletePreviousWord");
		expect(deletion.group).toBe("Chat & social");
		expect(
			conflictingClientBindings(
				defaults,
				deletion,
				{ key: "w", ctrl: true },
				null,
			),
		).toEqual([]);
		expect(
			conflictingClientBindings(
				defaults,
				deletion,
				{ key: "PageUp" },
				null,
			).map((entry) => entry.id),
		).toContain("client.chatPreviousPage");
		expect(
			conflictingClientBindings(
				defaults,
				deletion,
				{ key: "c", ctrl: true },
				null,
			),
		).toEqual([]);
	});
	it("presents rest posture among movement bindings", () => {
		expect(row("client.cycleRestPosture")).toMatchObject({
			label: "Cycle rest posture",
			group: "Movement",
		});
	});
	it("captures physical Space consistently when its logical key is unidentified", () => {
		for (const key of [" ", "Unidentified"]) {
			expect(
				captureClientBinding({ ...ctrlDigitTwo, key, code: "Space" }),
			).toEqual({
				code: "Space",
				shift: false,
				ctrl: true,
				alt: false,
				meta: false,
			});
		}
		expect(
			captureClientBinding({
				...ctrlDigitTwo,
				key: "Unidentified",
				code: "KeyQ",
			}),
		).toMatchObject({ code: "KeyQ" });
		expect(
			captureClientBinding({ ...ctrlDigitTwo, key: "q", code: "KeyQ" }),
		).toMatchObject({ key: "q" });
	});

	it("normalizes saved Space selectors without changing modifiers or alternate bindings", () => {
		const restored = clientKeyboardSettingsSchema.parse({
			...defaults,
			client: {
				...defaults.client,
				preciseJump: [{ key: " ", ctrl: true }, { key: "F8" }],
			},
			character: {
				...defaults.character,
				jump: [{ key: " ", ctrl: false }],
			},
		});
		expect(restored.client.preciseJump).toEqual([
			{ code: "Space", ctrl: true },
			{ key: "F8" },
		]);
		expect(restored.character.jump).toEqual([{ code: "Space", ctrl: false }]);
	});

	it.each([
		["Interactable", "SmartCombat"],
		["Creature", "SmartCombat"],
		["UnopenedCorpse", "Corpse"],
	] as const)(
		"renames saved %s shortcuts without losing remaps or overriding %s bindings",
		(legacy, current) => {
			const nextAction = `next${current}` as const;
			const previousAction = `previous${current}` as const;
			const savedClient = { ...defaults.client };
			Reflect.deleteProperty(savedClient, nextAction);
			Reflect.deleteProperty(savedClient, previousAction);
			Reflect.set(savedClient, `next${legacy}`, [{ key: "F8" }]);
			Reflect.set(savedClient, `previous${legacy}`, []);
			Reflect.set(savedClient, "nextHostile", [{ key: "F9" }]);
			Reflect.set(savedClient, "previousHostile", []);
			const saved = {
				...defaults,
				client: savedClient,
			};
			const restored = clientKeyboardSettingsSchema.parse(saved);
			expect(restored.client[nextAction]).toEqual([{ key: "F8" }]);
			expect(restored.client[previousAction]).toEqual([]);
			const explicit = clientKeyboardSettingsSchema.parse({
				...saved,
				client: { ...savedClient, [nextAction]: [] },
			});
			expect(explicit.client[nextAction]).toEqual([]);
		},
	);

	it("checks panel toggles against every overlapping keyboard context", () => {
		const panel = row("client.toggleInventory");
		for (const id of [
			"character.forward",
			"client.toggleCombat",
			"client.toggleCharacter",
			"preciseJump.increasePower",
			"actionBars.commands.up",
		]) {
			const binding = {
				key: "F8",
				shift: false,
				ctrl: false,
				alt: false,
				meta: false,
			};
			const settings = replaceClientBinding(defaults, row(id).reference, [
				binding,
			]);
			expect(
				conflictingClientBindings(settings, panel, binding, null).map(
					(entry) => entry.id,
				),
			).toContain(id);
		}
	});
	it("distinguishes a panel toggle from a shifted precise-jump binding", () => {
		const settings = replaceClientBinding(
			defaults,
			row("client.preciseJump").reference,
			[{ key: "j", shift: true }],
		);
		expect(
			conflictingClientBindings(
				settings,
				row("client.toggleJournal"),
				{ key: "j", shift: false },
				null,
			).map((entry) => entry.id),
		).not.toContain("client.preciseJump");
	});
	it("keeps chat activation ahead of movement but detects competing activations", () => {
		const toggle = row("client.toggleChatHistory");
		expect(
			conflictingClientBindings(
				defaults,
				toggle,
				{ key: "c", ctrl: true },
				null,
			),
		).toEqual([]);
		expect(
			conflictingClientBindings(defaults, toggle, { key: "Enter" }, null).map(
				(entry) => entry.id,
			),
		).toContain("client.chat");
	});
	it("covers the independent persisted keyboard address universe", () => {
		const expected: string[] = [];
		for (const [group, entries] of Object.entries(defaults)) {
			for (const [name, value] of Object.entries(entries)) {
				if (Array.isArray(value)) expected.push(`${group}.${name}`);
				else if (typeof value === "object")
					for (const index of Object.keys(value))
						expected.push(`${group}.${name}.${index}`);
			}
		}
		expect(CLIENT_BINDING_ROWS.map((row) => row.id).sort()).toEqual(
			expected.sort(),
		);
	});

	it("presents current alternatives, empty bindings, and platform modifiers for Select self", () => {
		const reference = { kind: "client", action: "selectSelf" } as const;
		const settings = replaceClientBinding(defaults, reference, [
			{ code: "KeyQ", meta: true },
			{ key: "é" },
		]);
		expect(presentClientBinding(settings, reference, "mac")).toEqual({
			hint: "⌘Q",
			description: "Command + Q / é",
		});
		expect(
			presentClientBinding(settings, reference, "windows").description,
		).toBe("Windows + Q / é");
		expect(
			presentClientBinding(
				replaceClientBinding(settings, reference, []),
				reference,
				"linux",
			),
		).toEqual({ hint: null, description: "Unbound" });
	});

	it("keeps power remaps independent while checking live precise controls", () => {
		const power = row("preciseJump.increasePower");
		const settings = replaceClientBinding(defaults, power.reference, [
			{ key: "i" },
		]);
		expect(settings.character).toBe(defaults.character);
		expect(presentClientBinding(settings, power.reference, "linux").hint).toBe(
			"I",
		);
		expect(
			conflictingClientBindings(settings, power, { key: "w" }, null),
		).toEqual([]);
		expect(
			conflictingClientBindings(settings, power, { key: "a" }, null).map(
				(row) => row.id,
			),
		).toEqual(["character.turnLeft"]);
		expect(
			conflictingClientBindings(settings, power, { code: "Space" }, null).map(
				(row) => row.id,
			),
		).toEqual(["character.jump"]);
	});
	it("shows all spell tabs before spell slots in one Spells group", () => {
		const groups = CLIENT_BINDING_GROUPS.filter(
			(group) => group.title === "Spells",
		);
		expect(groups).toHaveLength(1);
		expect(groups[0].rows.map((row) => row.id)).toEqual([
			"spellBar.previousTab",
			"spellBar.nextTab",
			...ACTION_SLOT_INDICES.map((index) => `spellBar.tabs.${index}`),
			"spellBar.caster",
			...ACTION_SLOT_INDICES.map((index) => `spellBar.cells.${index}`),
		]);
	});

	it("shows action-bar focus bindings before cells and commands", () => {
		const groups = CLIENT_BINDING_GROUPS.filter(
			(group) => group.title === "Action bars",
		);
		expect(groups).toHaveLength(1);
		expect(groups[0].rows.map((row) => row.id)).toEqual([
			...ACTION_SLOT_INDICES.map((index) => `actionBars.focus.${index}`),
			...ACTION_SLOT_INDICES.map((index) => `actionBars.cells.${index}`),
			...ACTION_BAR_COMMANDS.map((action) => `actionBars.commands.${action}`),
		]);
	});

	it("covers every default action and accepts its context-specific overlaps", () => {
		expect(new Set(CLIENT_BINDING_ROWS.map((row) => row.id)).size).toBe(
			CLIENT_BINDING_ROWS.length,
		);
		for (const row of CLIENT_BINDING_ROWS) {
			for (const binding of readClientBinding(defaults, row.reference)) {
				expect(
					conflictingClientBindings(defaults, row, binding, null),
					row.id,
				).toEqual([]);
			}
		}
	});

	it("replaces only an overlapping alternative in the same dispatch context", () => {
		const forward = CLIENT_BINDING_ROWS.find(
			(row) => row.id === "character.forward",
		);
		const backward = CLIENT_BINDING_ROWS.find(
			(row) => row.id === "character.backward",
		);
		if (forward === undefined || backward === undefined)
			throw new Error("Missing movement row");
		const binding = { key: "s", ctrl: false, alt: false, meta: false };
		const conflicts = conflictingClientBindings(
			defaults,
			forward,
			binding,
			null,
		);
		expect(conflicts.map((row) => row.id)).toEqual([backward.id]);
		const next = replaceConflictingClientBindings(
			defaults,
			forward,
			[...readClientBinding(defaults, forward.reference), binding],
			conflicts,
			null,
		);
		expect(readClientBinding(next, backward.reference)).toEqual([]);
		expect(readClientBinding(next, forward.reference)).toContainEqual(binding);
	});

	it("treats shared cancellation as active inside a focused action bar", () => {
		const cancel = CLIENT_BINDING_ROWS.find(
			(row) => row.id === "client.cancel",
		);
		if (cancel === undefined)
			throw new Error("Missing client cancellation row");
		expect(
			conflictingClientBindings(
				defaults,
				cancel,
				{
					key: "Enter",
				},
				null,
			).map((row) => row.id),
		).toContain("actionBars.commands.confirm");
	});

	it("rejects Ctrl+2 on action bar 1 while action bar 2 owns that chord", () => {
		const first = row("actionBars.focus.0");
		const second = row("actionBars.focus.1");
		const binding = captureClientBinding(ctrlDigitTwo);
		expect(binding).toEqual({
			code: "Digit2",
			shift: false,
			ctrl: true,
			alt: false,
			meta: false,
		});
		expect(captureClientBinding({ ...ctrlDigitTwo, key: "é" })).toEqual(
			binding,
		);
		const conflicts = conflictingClientBindings(
			defaults,
			first,
			binding,
			ctrlDigitTwo,
		);
		expect(conflicts).toContain(second);
	});

	it("uses the observed event to replace a legacy key binding with a code binding", () => {
		const first = row("actionBars.focus.0");
		const second = row("actionBars.focus.1");
		const legacy = {
			key: "2",
			shift: false,
			ctrl: true,
			alt: false,
			meta: false,
		};
		const settings = replaceClientBinding(defaults, second.reference, [legacy]);
		const binding = captureClientBinding(ctrlDigitTwo);
		const conflicts = conflictingClientBindings(
			settings,
			first,
			binding,
			ctrlDigitTwo,
		);
		expect(conflicts).toContain(second);
		const next = replaceConflictingClientBindings(
			settings,
			first,
			[...readClientBinding(settings, first.reference), binding],
			conflicts,
			ctrlDigitTwo,
		);
		expect(readClientBinding(next, second.reference)).toEqual([]);
	});

	it("distinguishes numpad digits and permits different combat contexts", () => {
		const first = row("actionBars.focus.0");
		const spell = row("spellBar.tabs.1");
		const combat = row("combatBar.heights.1");
		const numpad = {
			key: "2",
			code: "Numpad2",
			shiftKey: false,
			ctrlKey: true,
			altKey: false,
			metaKey: false,
		};
		const binding = captureClientBinding(numpad);
		expect(binding).toMatchObject({ code: "Numpad2" });
		expect(conflictingClientBindings(defaults, first, binding, numpad)).toEqual(
			[],
		);
		const shared = readClientBinding(defaults, combat.reference)[0];
		expect(conflictingClientBindings(defaults, spell, shared, null)).toEqual(
			[],
		);
	});

	it("keeps default give, drop, toggleHud, and toggleCinematicCamera non-overlapping and migrates legacy unscoped give", () => {
		const give = row("client.give");
		const drop = row("client.drop");
		const toggleHud = row("client.toggleHud");
		const toggleCinematicCamera = row("client.toggleCinematicCamera");
		expect(drop.group).toBe("Interaction & items");
		expect(toggleHud.group).toBe("Interface");
		expect(toggleCinematicCamera.group).toBe("Camera");
		expect(
			conflictingClientBindings(
				defaults,
				toggleCinematicCamera,
				readClientBinding(
					defaults,
					row("preciseJump.increasePower").reference,
				)[0],
				null,
			).map((entry) => entry.id),
		).toContain("preciseJump.increasePower");
		expect(
			conflictingClientBindings(
				defaults,
				toggleCinematicCamera,
				readClientBinding(defaults, row("actionBars.commands.up").reference)[0],
				null,
			).map((entry) => entry.id),
		).toContain("actionBars.commands.up");
		expect(
			conflictingClientBindings(
				defaults,
				drop,
				readClientBinding(defaults, drop.reference)[0],
				null,
			),
		).toEqual([]);
		expect(
			conflictingClientBindings(
				defaults,
				toggleHud,
				readClientBinding(defaults, toggleHud.reference)[0],
				null,
			),
		).toEqual([]);
		expect(
			conflictingClientBindings(
				defaults,
				toggleCinematicCamera,
				readClientBinding(defaults, toggleCinematicCamera.reference)[0],
				null,
			),
		).toEqual([]);
		const restored = clientKeyboardSettingsSchema.parse({
			...defaults,
			client: {
				...defaults.client,
				give: [{ key: "g", ctrl: false, alt: false, meta: false }],
			},
		});
		expect(restored.client.give).toEqual([
			{ key: "g", shift: false, ctrl: false, alt: false, meta: false },
		]);
		expect(
			conflictingClientBindings(
				restored,
				give,
				readClientBinding(restored, give.reference)[0],
				null,
			),
		).toEqual([]);
	});
});

it("keeps spell tab cycling separate from chat paging while detecting game conflicts", () => {
	const cycle = row("spellBar.previousTab");
	expect(cycle.contexts).toEqual(["game-magic"]);
	expect(
		conflictingClientBindings(defaults, cycle, { key: "PageUp" }, null),
	).toEqual([]);
	expect(
		conflictingClientBindings(
			defaults,
			cycle,
			{ code: "Digit1", shift: true },
			null,
		).map((entry) => entry.id),
	).toContain("spellBar.tabs.0");
});
