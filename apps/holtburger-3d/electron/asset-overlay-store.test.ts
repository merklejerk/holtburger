import { mkdir, mkdtemp, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { AssetOverlayStore } from "./asset-overlay-store.js";

const SHA_A = "a".repeat(64);
const SHA_B = "b".repeat(64);
const SHA_C = "c".repeat(64);

const directories: string[] = [];

async function makeStore(): Promise<{
	root: string;
	store: AssetOverlayStore;
}> {
	const root = await mkdtemp(join(tmpdir(), "h3d-overlay-store-"));
	directories.push(root);
	const store = new AssetOverlayStore(root);
	await store.load();
	return { root, store };
}

afterEach(async () => {
	await Promise.all(
		directories
			.splice(0)
			.map((dir) => rm(dir, { recursive: true, force: true })),
	);
});

describe("AssetOverlayStore", () => {
	it("cleans orphaned tmp files on load and commits immutable packs atomically", async () => {
		const root = await mkdtemp(join(tmpdir(), "h3d-overlay-store-"));
		directories.push(root);
		const orphanDir = join(root, "tmp");
		await mkdir(orphanDir, { recursive: true });
		await writeFile(join(orphanDir, "stale.zip"), "stale");

		const store = new AssetOverlayStore(root);
		await store.load();
		await expect(stat(orphanDir)).rejects.toThrow();

		const staged = await store.createTempPath(".hba");
		await writeFile(staged, "hba-bytes");
		const committed = await store.commitPack(SHA_A, staged);
		expect(committed).toBe(store.packPath(SHA_A));
		expect(await store.hasPack(SHA_A)).toBe(true);
		expect(await store.stats()).toEqual({ packCount: 1, totalBytes: 9 });
	});

	it("returns cached overlays highest-precedence-first and garbage-collects unreferenced packs", async () => {
		const { store } = await makeStore();
		const commit = async (sha: string, bytes: string) => {
			const staged = await store.createTempPath(".hba");
			await writeFile(staged, bytes);
			await store.commitPack(sha, staged);
		};

		// Server 1 commits & pins [A, B]; then Server 2 commits C & pins [A, C].
		await commit(SHA_A, "pack-a");
		await commit(SHA_B, "pack-bb");
		await store.setPinnedPacks("server1:9000", [SHA_A, SHA_B]);

		await commit(SHA_C, "pack-ccc");
		await store.setPinnedPacks("server2:9000", [SHA_A, SHA_C]);
		expect(await store.resolveCachedOverlays("server1:9000")).toEqual([
			store.packPath(SHA_B),
			store.packPath(SHA_A),
		]);

		// Server 1 rolls over from B -> C: B is now unreferenced and must be GC'd, A & C remain.
		await store.setPinnedPacks("server1:9000", [SHA_A, SHA_C]);
		expect(await store.hasPack(SHA_B)).toBe(false);
		expect(await store.hasPack(SHA_A)).toBe(true);
		expect(await store.hasPack(SHA_C)).toBe(true);

		// Deleting Server 1 keeps A & C because Server 2 still pins them.
		await store.removeServer("server1:9000");
		expect(await store.hasPack(SHA_A)).toBe(true);
		expect(await store.hasPack(SHA_C)).toBe(true);

		// Deleting Server 2 while protecting C leaves C untouched and deletes A.
		await store.removeServer("server2:9000", new Set([store.packPath(SHA_C)]));
		expect(await store.hasPack(SHA_A)).toBe(false);
		expect(await store.hasPack(SHA_C)).toBe(true);
	});

	it("returns null from resolveCachedOverlays if any pinned pack is missing and clears cache cleanly", async () => {
		const { store } = await makeStore();
		const staged = await store.createTempPath(".hba");
		await writeFile(staged, "pack-a");
		await store.commitPack(SHA_A, staged);
		await store.setPinnedPacks("server1:9000", [SHA_A, SHA_B]);

		// SHA_B is missing on disk, so cached fallback must not claim a complete set.
		expect(await store.resolveCachedOverlays("server1:9000")).toBeNull();

		const stats = await store.clearPacks();
		expect(stats).toEqual({ packCount: 0, totalBytes: 0 });
		expect(await store.hasPack(SHA_A)).toBe(false);
	});

	it("reports per-server cached pack stats and clears one server without deleting shared packs", async () => {
		const { store } = await makeStore();
		const commit = async (sha: string, bytes: string) => {
			const staged = await store.createTempPath(".hba");
			await writeFile(staged, bytes);
			await store.commitPack(sha, staged);
		};
		await commit(SHA_A, "shared");
		await commit(SHA_B, "only-one");
		await store.setPinnedPacks("server1:9000", [SHA_A, SHA_B]);
		await store.setPinnedPacks("server2:9000", [SHA_A]);

		expect(await store.serverStats("server1:9000")).toEqual({
			packCount: 2,
			totalBytes: 14,
		});
		expect(await store.serverStats("server2:9000")).toEqual({
			packCount: 1,
			totalBytes: 6,
		});
		expect(await store.serverStats("unknown:9000")).toEqual({
			packCount: 0,
			totalBytes: 0,
		});

		await store.removeServer("server1:9000");
		expect(await store.serverStats("server1:9000")).toEqual({
			packCount: 0,
			totalBytes: 0,
		});
		expect(await store.hasPack(SHA_B)).toBe(false);
		expect(await store.hasPack(SHA_A)).toBe(true);
		expect(await store.serverStats("server2:9000")).toEqual({
			packCount: 1,
			totalBytes: 6,
		});
	});
});
