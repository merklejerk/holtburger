import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PluginSurfaceUpdate } from "../../src/app/plugins/plugin-ipc-contract.js";
import { HOST_PLUGIN_API } from "../../src/app/plugins/plugin-manifest-contract.js";
import type { PluginMessagePortLike, PluginWorkerHost } from "./host-window.js";
import { PluginManager, type PluginLiveApiBridge } from "./manager.js";
import { PluginStorageStore } from "./storage-store.js";
import { PluginStore } from "./store.js";

const tempDirs: string[] = [];

afterEach(async () => {
	while (tempDirs.length > 0) {
		const dir = tempDirs.pop();
		if (dir !== undefined) await rm(dir, { recursive: true, force: true });
	}
});

class MockWorkerPort implements PluginMessagePortLike {
	readonly sentToWorker: unknown[] = [];
	#onMainReceive: ((msg: unknown) => void) | null = null;
	closed = false;

	postMessage(message: unknown): void {
		this.sentToWorker.push(message);
	}
	onMessage(handler: (message: unknown) => void): void {
		this.#onMainReceive = handler;
	}
	close(): void {
		this.closed = true;
	}
	emitFromWorker(message: unknown): void {
		this.#onMainReceive?.(message);
	}
}

class MockWorkerHost implements PluginWorkerHost {
	readonly spawned = new Map<
		string,
		{ source: string; port: MockWorkerPort; count: number }
	>();
	readonly allPorts: MockWorkerPort[] = [];
	readonly terminated: string[] = [];
	readonly #processGoneListeners = new Set<(reason: string) => void>();
	spawnGate: (() => Promise<void>) | null = null;

	async spawnWorker(
		pluginId: string,
		workerSource: string,
	): Promise<PluginMessagePortLike> {
		if (this.spawnGate !== null) {
			await this.spawnGate();
		}
		const prev = this.spawned.get(pluginId);
		const port = new MockWorkerPort();
		this.allPorts.push(port);
		this.spawned.set(pluginId, {
			source: workerSource,
			port,
			count: (prev?.count ?? 0) + 1,
		});
		return port;
	}
	terminateWorker(pluginId: string): void {
		this.terminated.push(pluginId);
	}
	terminateAll(): void {}
	async openDevTools(): Promise<void> {}
	onWorkerError(): () => void {
		return () => {};
	}
	onHostProcessGone(handler: (reason: string) => void): () => void {
		this.#processGoneListeners.add(handler);
		return () => this.#processGoneListeners.delete(handler);
	}
	emitHostProcessGone(reason: string): void {
		for (const listener of this.#processGoneListeners) listener(reason);
	}
	destroy(): void {}
}

function makeLiveApiMock(): PluginLiveApiBridge {
	return {
		query: vi.fn(async (q: unknown) => {
			if ((q as { kind?: string })?.kind === "info") {
				return { apiVersion: "2.1.0", schemaHash: "abcd1234" };
			}
			return { health: 100 };
		}),
		preview: vi.fn(async () => ({ kind: "ok" })),
		command: vi.fn(async () => ({ accepted: true })),
		pollEvents: vi.fn(async () => ({ events: [], nextSeq: 1 })),
		setEventStreamEnabled: vi.fn(async () => undefined),
	};
}

async function createPluginDir(
	root: string,
	manifest: Record<string, unknown>,
	source = "h3d.log('boot');",
): Promise<string> {
	const dir = join(root, String(manifest.id));
	await mkdir(dir, { recursive: true });
	await writeFile(join(dir, "manifest.json"), JSON.stringify(manifest));
	await writeFile(join(dir, "plugin.js"), source);
	return dir;
}

async function createHarness() {
	const root = await mkdtemp(join(tmpdir(), "hb-plugin-mgr-"));
	tempDirs.push(root);
	const store = new PluginStore(join(root, "plugins"));
	const storage = new PluginStorageStore(join(root, "storage"));
	const workerHost = new MockWorkerHost();
	const surfaceUpdates: PluginSurfaceUpdate[] = [];
	const fetchImpl = vi.fn(
		async () => new Response('{"ok":true}', { status: 200 }),
	);
	const manager = new PluginManager({
		store,
		storage,
		workerHost,
		fetchImpl,
		onSnapshotChanged: () => {},
		onSurfaceUpdate: (update) => surfaceUpdates.push(update),
	});
	await manager.init();
	const liveApi = makeLiveApiMock();
	return {
		root,
		store,
		storage,
		workerHost,
		surfaceUpdates,
		fetchImpl,
		manager,
		liveApi,
	};
}

describe("PluginManager", () => {
	it("enforces version admission and network approval before spawning Workers", async () => {
		const { root, workerHost, manager, liveApi } = await createHarness();
		const compatDir = await createPluginDir(root, {
			id: "oracle",
			name: "Oracle",
			version: "1.0.0",
			pluginApi: HOST_PLUGIN_API,
			liveApi: "^2.1.0",
			network: ["raw.githubusercontent.com"],
		});
		const incompatDir = await createPluginDir(root, {
			id: "old-plugin",
			name: "Old",
			version: "0.1.0",
			pluginApi: HOST_PLUGIN_API + 9,
			liveApi: "^2.1.0",
		});
		await manager.linkDevFolder(compatDir);
		await manager.linkDevFolder(incompatDir);

		await manager.attachSession({ serverScope: "coldeve:9000", liveApi });
		await manager.updateClientContext({
			inWorld: true,
			characterKey: "coldeve:9000/0x50000001",
		});

		const snap = manager.snapshot();
		expect(snap.plugins.find((p) => p.id === "old-plugin")?.status).toBe(
			"incompatible",
		);
		expect(snap.plugins.find((p) => p.id === "oracle")?.status).toBe(
			"needs-network-approval",
		);
		expect(workerHost.spawned.size).toBe(0);

		await manager.approveDomains("oracle", ["raw.githubusercontent.com"]);
		const oracleWorker = workerHost.spawned.get("oracle");
		expect(oracleWorker?.source).toContain('"fetch"');
		expect(oracleWorker?.source).toContain("hb-plugin-host://oracle/plugin.js");

		manager.destroy();
	});

	it("brokers events, proxied HTTP, raw UTF-8 assets, UI commits, chat filters, and devState across reload", async () => {
		const { root, workerHost, surfaceUpdates, manager, liveApi } =
			await createHarness();
		const dir = await createPluginDir(root, {
			id: "oracle",
			name: "Oracle",
			version: "1.0.0",
			pluginApi: HOST_PLUGIN_API,
			liveApi: "^2.1.0",
			network: ["raw.githubusercontent.com"],
		});
		await mkdir(join(dir, "data"), { recursive: true });
		await writeFile(join(dir, "data", "notes.txt"), "hello raw asset");
		await manager.linkDevFolder(dir);
		await manager.approveDomains("oracle", ["raw.githubusercontent.com"]);
		await manager.attachSession({ serverScope: "coldeve:9000", liveApi });
		await manager.updateClientContext({
			inWorld: true,
			characterKey: "coldeve:9000/0x50000001",
		});

		const worker = workerHost.spawned.get("oracle")!;

		worker.port.emitFromWorker({ kind: "subscribe-topics", topics: ["chat"] });
		await vi.waitFor(() =>
			expect(liveApi.setEventStreamEnabled).toHaveBeenCalledWith(true),
		);

		worker.port.emitFromWorker({
			kind: "rpc",
			reqId: 1,
			method: "http.request",
			params: {
				url: "https://raw.githubusercontent.com/list.json",
				method: "GET",
			},
		});
		worker.port.emitFromWorker({
			kind: "rpc",
			reqId: 2,
			method: "asset.load",
			params: { filename: "notes.txt" },
		});
		await vi.waitFor(() => {
			expect(worker.port.sentToWorker).toContainEqual(
				expect.objectContaining({ kind: "rpc-reply", reqId: 1, ok: true }),
			);
			expect(worker.port.sentToWorker).toContainEqual({
				kind: "rpc-reply",
				reqId: 2,
				ok: true,
				value: "hello raw asset",
			});
		});

		worker.port.emitFromWorker({
			kind: "ui-set-surface",
			surface: {
				surfaceId: "hud",
				mode: "overlay",
				title: "Void DoTs",
				clickThrough: true,
				tree: { kind: "text", text: "Curse: 12s" },
			},
		});
		expect(surfaceUpdates).toHaveLength(1);
		expect(surfaceUpdates[0]).toMatchObject({
			kind: "upsert",
			pluginId: "oracle",
		});

		worker.port.emitFromWorker({
			kind: "register-chat-filter",
			enabled: true,
			channels: ["broadcast"],
		});
		const filterPromise = manager.filterChatLines([
			{ channel: "broadcast", text: "quest_a - 1 solves (0)", sender: null },
		]);
		const req = worker.port.sentToWorker.find(
			(m) => (m as { kind?: string }).kind === "filter-chat",
		) as { reqId: number };
		worker.port.emitFromWorker({
			kind: "filter-chat-reply",
			reqId: req.reqId,
			verdicts: [{ action: "eat" }],
		});
		expect(await filterPromise).toEqual([{ action: "eat" }]);

		worker.port.emitFromWorker({
			kind: "rpc",
			reqId: 3,
			method: "dev-state.set",
			params: { key: "cachedQuests", value: ["q1", "q2"] },
		});
		await vi.waitFor(() =>
			expect(worker.port.sentToWorker).toContainEqual(
				expect.objectContaining({ kind: "rpc-reply", reqId: 3, ok: true }),
			),
		);
		await manager.reloadPlugin("oracle");
		const reloaded = workerHost.spawned.get("oracle")!;
		expect(reloaded.count).toBe(2);
		reloaded.port.emitFromWorker({
			kind: "rpc",
			reqId: 4,
			method: "dev-state.get",
			params: { key: "cachedQuests" },
		});
		await vi.waitFor(() =>
			expect(reloaded.port.sentToWorker).toContainEqual({
				kind: "rpc-reply",
				reqId: 4,
				ok: true,
				value: ["q1", "q2"],
			}),
		);

		manager.destroy();
	});

	it("rejects non-JSON RPC payloads and honors deleteData on uninstall", async () => {
		const { root, storage, workerHost, manager, liveApi } =
			await createHarness();
		const dir = await createPluginDir(root, {
			id: "oracle",
			name: "Oracle",
			version: "1.0.0",
			pluginApi: HOST_PLUGIN_API,
			liveApi: "^2.1.0",
		});
		await manager.linkDevFolder(dir);
		await manager.attachSession({ serverScope: "coldeve:9000", liveApi });
		await manager.updateClientContext({
			inWorld: true,
			characterKey: "coldeve:9000/0x50000001",
		});
		const worker = workerHost.spawned.get("oracle")!;

		const badRpcs: { reqId: number; method: string; params: unknown }[] = [
			{
				reqId: 10,
				method: "live-api.query",
				params: { query: { kind: "info", bad: Number.NaN } },
			},
			{
				reqId: 11,
				method: "live-api.query",
				params: { query: { kind: "info", bad: 42n } },
			},
			{
				reqId: 12,
				method: "live-api.query",
				params: { query: { kind: "info", bad: new Uint8Array([1, 2]) } },
			},
			{
				reqId: 13,
				method: "live-api.query",
				params: { query: { kind: "info", bad: new Map() } },
			},
			{ reqId: 14, method: "live-api.poll-events", params: { since: -1 } },
			{ reqId: 15, method: "live-api.poll-events", params: { since: 1.5 } },
			{
				reqId: 16,
				method: "live-api.poll-events",
				params: { since: 0, limit: 0 },
			},
		];
		for (const rpc of badRpcs) {
			worker.port.emitFromWorker({ kind: "rpc", ...rpc });
		}
		for (const rpc of badRpcs) {
			await vi.waitFor(() =>
				expect(worker.port.sentToWorker).toContainEqual(
					expect.objectContaining({
						kind: "rpc-reply",
						reqId: rpc.reqId,
						ok: false,
						error: expect.objectContaining({ code: "invalid_request" }),
					}),
				),
			);
		}

		worker.port.emitFromWorker({
			kind: "rpc",
			reqId: 20,
			method: "storage.set",
			params: { scope: "global", key: "keepMe", value: { ok: true } },
		});
		await vi.waitFor(() =>
			expect(worker.port.sentToWorker).toContainEqual(
				expect.objectContaining({ kind: "rpc-reply", reqId: 20, ok: true }),
			),
		);
		expect(await storage.usageBytes("oracle")).toBeGreaterThan(0);

		await manager.uninstall("oracle", { deleteData: false });
		expect(await storage.usageBytes("oracle")).toBeGreaterThan(0);

		await manager.linkDevFolder(dir);
		await manager.uninstall("oracle", { deleteData: true });
		expect(await storage.usageBytes("oracle")).toBe(0);

		manager.destroy();
	});

	it("preserves disabled/incompatible status on detachSession, closes ports on sandbox crash, and keeps broken manifests visible", async () => {
		const { root, workerHost, manager, liveApi } = await createHarness();
		const activeDir = await createPluginDir(root, {
			id: "active-one",
			name: "Active",
			version: "1.0.0",
			pluginApi: HOST_PLUGIN_API,
			liveApi: "^2.1.0",
		});
		const disabledDir = await createPluginDir(root, {
			id: "disabled-one",
			name: "Disabled",
			version: "1.0.0",
			pluginApi: HOST_PLUGIN_API,
			liveApi: "^2.1.0",
		});
		const incompatDir = await createPluginDir(root, {
			id: "incompat-one",
			name: "Incompat",
			version: "1.0.0",
			pluginApi: HOST_PLUGIN_API + 5,
			liveApi: "^2.1.0",
		});
		await manager.linkDevFolder(activeDir);
		await manager.linkDevFolder(disabledDir);
		await manager.linkDevFolder(incompatDir);
		await manager.setEnabled("disabled-one", false, "global");

		await manager.attachSession({ serverScope: "coldeve:9000", liveApi });
		await manager.updateClientContext({
			inWorld: true,
			characterKey: "coldeve:9000/0x50000001",
		});

		const firstPort = workerHost.spawned.get("active-one")!.port;
		// 3 sandbox crashes close each port cleanly and quarantine the plugin.
		workerHost.emitHostProcessGone("oom");
		await vi.waitFor(() => expect(firstPort.closed).toBe(true));
		await vi.waitFor(() =>
			expect(workerHost.spawned.get("active-one")?.count).toBe(2),
		);
		workerHost.emitHostProcessGone("oom");
		await vi.waitFor(() =>
			expect(workerHost.spawned.get("active-one")?.count).toBe(3),
		);
		workerHost.emitHostProcessGone("oom");
		await vi.waitFor(() =>
			expect(
				manager.snapshot().plugins.find((p) => p.id === "active-one")?.status,
			).toBe("quarantined"),
		);

		// Detaching session keeps disabled/incompatible/quarantined statuses accurate.
		await manager.detachSession();
		const afterDetach = manager.snapshot();
		expect(
			afterDetach.plugins.find((p) => p.id === "disabled-one")?.status,
		).toBe("disabled");
		expect(
			afterDetach.plugins.find((p) => p.id === "incompat-one")?.status,
		).toBe("incompatible");
		expect(afterDetach.plugins.find((p) => p.id === "active-one")?.status).toBe(
			"quarantined",
		);

		// Breaking a linked plugin's manifest.json keeps it visible with its error for Reload/Unlink.
		await writeFile(join(activeDir, "manifest.json"), "{ invalid json");
		await manager.reloadPlugin("active-one");
		const broken = manager
			.snapshot()
			.plugins.find((p) => p.id === "active-one");
		expect(broken).toBeDefined();
		expect(broken?.manifest).toBeNull();
		expect(broken?.status).toBe("crashed");
		expect(broken?.lastError).toBeTruthy();

		manager.destroy();
	});

	it("serializes overlapping lifecycle updates, isolates stale RPC replies across reload, cleans ghost surfaces, restarts on relink, and crashes on init-error", async () => {
		const { root, workerHost, surfaceUpdates, manager, liveApi } =
			await createHarness();
		const dirA = await createPluginDir(
			root,
			{
				id: "serial-plugin",
				name: "Serial v1",
				version: "1.0.0",
				pluginApi: HOST_PLUGIN_API,
				liveApi: "^2.1.0",
				network: ["raw.githubusercontent.com"],
			},
			"h3d.log('v1');",
		);
		await manager.linkDevFolder(dirA);
		await manager.approveDomains("serial-plugin", [
			"raw.githubusercontent.com",
		]);
		await manager.attachSession({ serverScope: "coldeve:9000", liveApi });

		// Overlapping updateClientContext calls while spawnWorker is suspended spawn only once.
		let releaseSpawn!: () => void;
		workerHost.spawnGate = () =>
			new Promise<void>((resolve) => {
				releaseSpawn = resolve;
			});
		const p1 = manager.updateClientContext({
			inWorld: true,
			characterKey: null,
		});
		const p2 = manager.updateClientContext({
			inWorld: true,
			characterKey: "coldeve:9000/0x50000001",
		});
		await vi.waitFor(() => expect(releaseSpawn).toBeTypeOf("function"));
		workerHost.spawnGate = null;
		releaseSpawn();
		await Promise.all([p1, p2]);
		expect(workerHost.spawned.get("serial-plugin")?.count).toBe(1);
		expect(workerHost.allPorts).toHaveLength(1);

		// Commit two surfaces, verify listActiveSurfaces() exposes them, then reload and drop one.
		const worker1 = workerHost.spawned.get("serial-plugin")!;
		worker1.port.emitFromWorker({
			kind: "ui-set-surface",
			surface: {
				surfaceId: "kept",
				mode: "window",
				title: "Kept",
				tree: { kind: "text", text: "a" },
			},
		});
		worker1.port.emitFromWorker({
			kind: "ui-set-surface",
			surface: {
				surfaceId: "dropped",
				mode: "overlay",
				title: "Dropped",
				tree: { kind: "text", text: "b" },
			},
		});
		await vi.waitFor(() =>
			expect(manager.listActiveSurfaces().map((s) => s.spec.surfaceId)).toEqual(
				["dropped", "kept"],
			),
		);

		// Start a slow live-api query (reqId: 1) on Worker 1, reload before it resolves,
		// and ensure Worker 1's late reply does NOT cross-talk to Worker 2.
		let resolveSlowQuery!: (v: unknown) => void;
		(liveApi.query as ReturnType<typeof vi.fn>).mockImplementationOnce(
			() =>
				new Promise((resolve) => {
					resolveSlowQuery = resolve;
				}),
		);
		worker1.port.emitFromWorker({
			kind: "rpc",
			reqId: 1,
			method: "live-api.query",
			params: { query: { kind: "self-state" } },
		});
		await vi.waitFor(() => expect(resolveSlowQuery).toBeTypeOf("function"));

		surfaceUpdates.length = 0;
		await manager.reloadPlugin("serial-plugin");
		const worker2 = workerHost.spawned.get("serial-plugin")!;
		expect(worker2.count).toBe(2);

		resolveSlowQuery({ stale: true });
		await new Promise((r) => setTimeout(r, 15));
		expect(worker2.port.sentToWorker).toEqual([]);

		// Worker 2 only re-commits "kept" and reports ready -> "dropped" receives a remove event.
		worker2.port.emitFromWorker({
			kind: "ui-set-surface",
			surface: {
				surfaceId: "kept",
				mode: "window",
				title: "Kept v2",
				tree: { kind: "text", text: "a2" },
			},
		});
		worker2.port.emitFromWorker({ kind: "ready" });
		expect(surfaceUpdates).toContainEqual({
			kind: "remove",
			pluginId: "serial-plugin",
			surfaceId: "dropped",
		});

		// Re-linking to a second folder immediately restarts the running worker with v2 source.
		const dirB = join(root, "relinked-dir");
		await mkdir(dirB, { recursive: true });
		await writeFile(
			join(dirB, "manifest.json"),
			JSON.stringify({
				id: "serial-plugin",
				name: "Serial v2",
				version: "2.0.0",
				pluginApi: HOST_PLUGIN_API,
				liveApi: "^2.1.0",
				network: ["raw.githubusercontent.com"],
			}),
		);
		await writeFile(join(dirB, "plugin.js"), "h3d.log('v2-relinked');");
		await manager.linkDevFolder(dirB);
		const worker3 = workerHost.spawned.get("serial-plugin")!;
		expect(worker3.count).toBe(3);
		expect(worker3.source).toContain("v2-relinked");

		// Top-level init-error stops the worker and marks status crashed with lastError.
		worker3.port.emitFromWorker({
			kind: "init-error",
			message: "ReferenceError: boom is not defined",
		});
		await vi.waitFor(() =>
			expect(
				manager.snapshot().plugins.find((p) => p.id === "serial-plugin")
					?.status,
			).toBe("crashed"),
		);
		expect(
			manager.snapshot().plugins.find((p) => p.id === "serial-plugin")
				?.lastError,
		).toContain("boom");

		manager.destroy();
	});
});
