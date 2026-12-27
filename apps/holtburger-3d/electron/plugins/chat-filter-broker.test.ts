import { describe, expect, it } from "vitest";
import type {
	PluginChatFilterLine,
	PluginChatFilterVerdict,
} from "../../src/app/plugins/plugin-ipc-contract.js";
import {
	ChatFilterBroker,
	type Tier2ChatFilterRunner,
} from "./chat-filter-broker.js";

function noopTier2(): Tier2ChatFilterRunner {
	return {
		hasActiveChatFilters: () => false,
		filterChatLines: async (lines) => lines.map(() => ({ action: "pass" })),
	};
}

describe("ChatFilterBroker", () => {
	it("evaluates Tier-1 line eat and style rules synchronously", () => {
		let now = 1_000;
		const broker = new ChatFilterBroker(noopTier2(), { now: () => now });
		broker.handleRulesEvent({
			kind: "upsert",
			rules: [
				{
					id: "hide-spam",
					namespace: "spam",
					channels: ["server"],
					match: { kind: "line", pattern: "^\\[SPAM\\]" },
					action: { kind: "eat" },
					ttlMs: 5_000,
				},
				{
					id: "tag-xp",
					namespace: "xp",
					channels: ["server"],
					match: { kind: "line", pattern: "experience points" },
					action: { kind: "style", prefix: "[XP]" },
				},
			],
		});

		const eaten = broker.processChatMessage({
			kind: "server",
			category: "server",
			message: "[SPAM] Buy pyreals!",
		});
		expect(eaten).toEqual({ forward: false });

		const styled = broker.processChatMessage({
			kind: "server",
			category: "server",
			message: "You earned 500 experience points.",
		});
		expect(styled).toEqual({
			forward: true,
			payload: {
				kind: "server",
				category: "server",
				message: "[XP] You earned 500 experience points.",
			},
		});

		// TTL expiration drops the timed rule while keeping the persistent rule.
		now = 7_000;
		const afterExpiry = broker.processChatMessage({
			kind: "server",
			category: "server",
			message: "[SPAM] Now visible again",
		});
		expect(afterExpiry).toEqual({
			forward: true,
			payload: {
				kind: "server",
				category: "server",
				message: "[SPAM] Now visible again",
			},
		});
		expect(broker.activeRuleCount()).toBe(1);
	});

	it("suppresses a 200-line /myquests burst via Tier-1 block rule with idle timeout", () => {
		let now = 10_000;
		const broker = new ChatFilterBroker(noopTier2(), { now: () => now });
		broker.handleRulesEvent({
			kind: "upsert",
			rules: [
				{
					id: "myquests-dump",
					namespace: "quest-log",
					channels: ["server"],
					match: {
						kind: "block",
						startPattern: "^Quest list:",
						endPattern: "^End of quests\\.$",
						idleTimeoutMs: 1_500,
						maxLines: 500,
					},
					action: { kind: "eat" },
				},
			],
		});

		const forwarded: string[] = [];
		const burst = [
			"Before quest dump",
			"Quest list:",
			...Array.from(
				{ length: 198 },
				(_, index) => `quest_${index} - 1/1 - 1700000000`,
			),
			"End of quests.",
			"After quest dump",
		];

		for (const line of burst) {
			now += 1;
			const decision = broker.processChatMessage({
				kind: "server",
				category: "server",
				message: line,
			});
			if ("forward" in decision && decision.forward) {
				forwarded.push((decision.payload as { message: string }).message);
			}
		}

		expect(forwarded).toEqual(["Before quest dump", "After quest dump"]);
	});

	it("preserves strict FIFO ordering across 200-line bursts batched through Tier-2 filters", async () => {
		const batchSizes: number[] = [];
		const tier2: Tier2ChatFilterRunner = {
			hasActiveChatFilters: (channel) => channel === "server",
			filterChatLines: async (
				lines: readonly PluginChatFilterLine[],
			): Promise<PluginChatFilterVerdict[]> => {
				batchSizes.push(lines.length);
				// Simulate async IPC hop with varying latency across batches.
				await new Promise((resolve) => setTimeout(resolve, 2));
				return lines.map((line) => {
					if (line.text.includes("DROP")) return { action: "eat" };
					if (line.text.includes("TAG")) {
						return { action: "modify", prefix: "[P]" };
					}
					return { action: "pass" };
				});
			},
		};

		const broker = new ChatFilterBroker(tier2);
		const delivered: string[] = [];
		const pending: Promise<void>[] = [];

		for (let i = 0; i < 200; i += 1) {
			const isTell = i % 25 === 0;
			const wire = isTell
				? {
						kind: "tell",
						category: "tell",
						target: null,
						sender: "Friend",
						speakerKind: "player",
						message: `tell-${i}`,
					}
				: {
						kind: "server",
						category: "server",
						message:
							i % 4 === 1
								? `DROP-${i}`
								: i % 4 === 2
									? `TAG-${i}`
									: `KEEP-${i}`,
					};
			const decision = broker.processChatMessage(wire);
			if (decision instanceof Promise) {
				pending.push(
					decision.then((resolved) => {
						if (resolved.forward) {
							delivered.push((resolved.payload as { message: string }).message);
						}
					}),
				);
			} else if (decision.forward) {
				delivered.push((decision.payload as { message: string }).message);
			}
		}

		await Promise.all(pending);

		// Verify multiple lines were coalesced into bounded batches.
		expect(batchSizes.length).toBeGreaterThan(1);
		expect(Math.max(...batchSizes)).toBeLessThanOrEqual(64);

		// Verify exact expected sequence and strict arrival ordering across both channels.
		const expected: string[] = [];
		for (let i = 0; i < 200; i += 1) {
			if (i % 25 === 0) {
				expected.push(`tell-${i}`);
			} else if (i % 4 === 1) {
				// eaten
			} else if (i % 4 === 2) {
				expected.push(`[P] TAG-${i}`);
			} else {
				expected.push(`KEEP-${i}`);
			}
		}
		expect(delivered).toEqual(expected);
	});

	it("fails open if Tier-2 runner throws", async () => {
		const tier2: Tier2ChatFilterRunner = {
			hasActiveChatFilters: () => true,
			filterChatLines: async () => {
				throw new Error("worker crash");
			},
		};
		const broker = new ChatFilterBroker(tier2);
		const result = await broker.processChatMessage({
			kind: "system",
			message: "Important notice",
		});
		expect(result).toEqual({
			forward: true,
			payload: { kind: "system", message: "Important notice" },
		});
	});
});
