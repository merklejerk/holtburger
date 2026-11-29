import { afterEach, describe, expect, it, vi } from "vitest";
import { ACTION_BADGE_ICONS, chooseActionBadgeIcon } from "./action-badge";
import {
	bindActionCell,
	cloneActionBar,
	isItemActionContent,
	requireActionBar,
} from "./action-bar-state";
import { reconcileActionBars } from "./action-bar-reconciliation";
import {
	CHAT_MACRO_MAX_LINES,
	chatMacroActionContentSchema,
	chatMacroLabel,
	chatMacroTooltip,
	formatChatMacroLines,
	parseChatMacroLines,
} from "./chat-macro";
import { clientCharacterSettingsSchema } from "../settings/settings-contract";
import { createDefaultClientCharacterSettings } from "../settings/settings-defaults";

const sampleMacro = () =>
	chatMacroActionContentSchema.parse({
		kind: "chat-macro",
		name: "Lifestone Bye",
		icon: "🌙",
		lines: ["*wave*", "See you all later!", "/ls"],
	});

describe("chat macro action cells", () => {
	afterEach(() => vi.restoreAllMocks());

	it("parses and formats multiline editor input while preserving leading spaces", () => {
		const lines = parseChatMacroLines(
			"\n*wave*\r\n  /literal slash\n   \n/ls\n",
		);
		expect(lines).toEqual(["*wave*", "  /literal slash", "/ls"]);
		expect(formatChatMacroLines(lines)).toBe("*wave*\n  /literal slash\n/ls");
	});

	it("rejects empty lines, empty macros, over-limit macros, and unknown icons", () => {
		const valid = sampleMacro();
		for (const candidate of [
			{ ...valid, icon: "not-a-choice" },
			{ ...valid, lines: [] },
			{ ...valid, lines: ["   "] },
			{
				...valid,
				lines: Array.from(
					{ length: CHAT_MACRO_MAX_LINES + 1 },
					(_, index) => `line ${index}`,
				),
			},
		]) {
			expect(chatMacroActionContentSchema.safeParse(candidate).success).toBe(
				false,
			);
		}
	});

	it("defaults unnamed macros and truncates long tooltip previews", () => {
		const unnamed = chatMacroActionContentSchema.parse({
			kind: "chat-macro",
			name: "   ",
			lines: Array.from({ length: 8 }, (_, index) => `line ${index + 1}`),
		});
		expect(unnamed.icon).toBe(ACTION_BADGE_ICONS[0]);
		expect(chatMacroLabel(unnamed)).toBe("Chat macro");
		expect(chatMacroTooltip(unnamed)).toBe(
			"Chat macro\nline 1\nline 2\nline 3\nline 4\nline 5\nline 6\n… (+2 more lines)",
		);
		expect(chatMacroTooltip(sampleMacro())).toBe(
			'Chat macro "Lifestone Bye"\n*wave*\nSee you all later!\n/ls',
		);
	});

	it("round trips inside character action bars and skips item reconciliation", () => {
		const macro = sampleMacro();
		expect(isItemActionContent(macro)).toBe(false);
		const defaults = createDefaultClientCharacterSettings();
		const bars = bindActionCell(
			defaults.actionBars,
			{ bar: 1, slot: 2 },
			macro,
		);
		const persisted = clientCharacterSettingsSchema.parse(
			JSON.parse(JSON.stringify({ ...defaults, actionBars: bars })),
		);
		expect(persisted.actionBars[0]?.slots[2]).toEqual(macro);
		expect(
			reconcileActionBars(bars, {
				kind: "current",
				level: {
					playerGuid: 1,
					revision: 1,
					projectileSupply: { kind: "not-applicable" },
					player: {
						pyrealBalance: null,
						burden: null,
						aetheriaActivation: null,
					},
					worldContainer: { kind: "closed" },
					entities: new Map(),
				},
			}),
		).toBe(bars);
	});

	it("excludes chat macro icons when choosing a new default badge icon", () => {
		vi.spyOn(Math, "random").mockReturnValue(0);
		let bars = createDefaultClientCharacterSettings().actionBars;
		bars = bindActionCell(
			bars,
			{ bar: 1, slot: 0 },
			{ ...sampleMacro(), icon: ACTION_BADGE_ICONS[0] },
		);
		expect(chooseActionBadgeIcon(bars)).toBe(ACTION_BADGE_ICONS[1]);

		const cloned = cloneActionBar(bars, 1, {
			id: 2,
			anchor: requireActionBar(bars, 1).anchor,
		});
		expect(cloned[1]?.slots[0]).toEqual({
			...sampleMacro(),
			icon: ACTION_BADGE_ICONS[0],
		});
	});
});
