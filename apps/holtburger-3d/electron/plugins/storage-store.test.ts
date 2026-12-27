import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { PluginStorageStore } from "./storage-store.js";

const tempDirs: string[] = [];

afterEach(async () => {
	while (tempDirs.length > 0) {
		const dir = tempDirs.pop();
		if (dir !== undefined) await rm(dir, { recursive: true, force: true });
	}
});

describe("PluginStorageStore", () => {
	it("isolates global, server, and character scopes and enforces total byte quota", async () => {
		const root = await mkdtemp(join(tmpdir(), "hb-plugin-storage-"));
		tempDirs.push(root);
		const store = new PluginStorageStore(root, 1024);

		const ctxA = {
			serverScope: "coldeve.example:9000",
			characterKey: "coldeve.example:9000/0x50000001",
		};
		const ctxB = {
			serverScope: "coldeve.example:9000",
			characterKey: "coldeve.example:9000/0x50000002",
		};

		await store.set("oracle", "global", "prefs", { compact: true }, ctxA);
		await store.set("oracle", "server", "mules", ["MuleOne"], ctxA);
		await store.set("oracle", "character", "quests", ["q1"], ctxA);

		// Character scope is isolated; server and global scopes are shared across alts.
		expect(await store.get("oracle", "character", "quests", ctxA)).toEqual([
			"q1",
		]);
		expect(await store.get("oracle", "character", "quests", ctxB)).toBeNull();
		expect(await store.get("oracle", "server", "mules", ctxB)).toEqual([
			"MuleOne",
		]);
		expect(await store.get("oracle", "global", "prefs", ctxB)).toEqual({
			compact: true,
		});
		expect(await store.keys("oracle", "server", ctxB)).toEqual(["mules"]);

		// Exceeding quota fails cleanly without corrupting previous values.
		await expect(
			store.set("oracle", "global", "huge", "x".repeat(2000), ctxA),
		).rejects.toThrow(/quota/i);
		expect(await store.get("oracle", "global", "prefs", ctxA)).toEqual({
			compact: true,
		});

		await store.delete("oracle", "character", "quests", ctxA);
		expect(await store.get("oracle", "character", "quests", ctxA)).toBeNull();
	});
});
