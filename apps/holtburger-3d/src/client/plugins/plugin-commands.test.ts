import { describe, expect, it, vi } from "vitest";
import {
	pluginCommandDefinitions,
	resolvePluginCommands,
	runClientPluginCommand,
} from "./plugin-commands";
import { makePluginsSnapshot, makePluginSummary } from "./plugin-test-fixtures";

describe("plugin-commands", () => {
	it("namespaces collisions with native commands and duplicate plugin commands", () => {
		const snapshot = makePluginsSnapshot([
			makePluginSummary("alpha", {
				status: "running",
				commands: [
					{ name: "qlog", syntax: "/qlog [show]", description: "Quest log" },
					{ name: "help", description: "Should never shadow native /help" },
					{ name: "dup", description: "Duplicate cmd A" },
				],
			}),
			makePluginSummary("beta", {
				status: "running",
				commands: [{ name: "dup", description: "Duplicate cmd B" }],
			}),
			makePluginSummary("stopped-one", {
				status: "stopped",
				commands: [{ name: "hidden", description: "Not running" }],
			}),
		]);

		const resolved = resolvePluginCommands(snapshot);
		expect(resolved.map((c) => c.invocation)).toEqual([
			"qlog",
			"alpha:help",
			"alpha:dup",
			"beta:dup",
		]);
		expect(resolved.find((c) => c.invocation === "qlog")?.namespaced).toBe(
			false,
		);
		expect(
			resolved.find((c) => c.invocation === "alpha:help")?.namespaced,
		).toBe(true);

		const defs = pluginCommandDefinitions(snapshot);
		expect(defs.map((d) => d.invocations[0])).toEqual([
			"qlog",
			"alpha:help",
			"alpha:dup",
			"beta:dup",
		]);
	});

	it("handles /plugin list, /plugin reload, /plugin action, and dynamic plugin commands", async () => {
		const snapshot = makePluginsSnapshot([
			makePluginSummary("quest-log-mini", {
				status: "running",
				commands: [
					{ name: "qlog", syntax: "/qlog [refresh]", description: "Quest log" },
				],
				actions: [{ id: "toggle", label: "Toggle" }],
			}),
		]);
		const reloadPlugin = vi.fn(async () => {});
		const dispatchAction = vi.fn(async () => {});
		const dispatchSlashCommand = vi.fn(async () => {});
		const messages: string[] = [];
		const deps = {
			readSnapshot: () => snapshot,
			reloadPlugin,
			dispatchAction,
			dispatchSlashCommand,
			appendChat: (msg: { message: string }) => {
				messages.push(msg.message);
			},
		};

		expect(await runClientPluginCommand("/plugin list", deps)).toBe(true);
		expect(messages.at(-1)).toContain("quest-log-mini (running, dev)");

		expect(
			await runClientPluginCommand("/plugin reload quest-log-mini", deps),
		).toBe(true);
		expect(reloadPlugin).toHaveBeenCalledWith("quest-log-mini");

		expect(
			await runClientPluginCommand(
				"/plugin action quest-log-mini toggle",
				deps,
			),
		).toBe(true);
		expect(dispatchAction).toHaveBeenCalledWith("quest-log-mini", "toggle");

		expect(await runClientPluginCommand("/qlog refresh now", deps)).toBe(true);
		expect(dispatchSlashCommand).toHaveBeenCalledWith(
			"quest-log-mini",
			"qlog",
			"refresh now",
		);

		expect(await runClientPluginCommand("/unknowncmd", deps)).toBe(false);
	});
});
