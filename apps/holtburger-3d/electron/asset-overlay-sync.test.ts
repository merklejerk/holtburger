import { createHash, randomUUID } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LauncherServer } from "../src/launcher/launcher-contract.js";
import {
	MAX_HTTP_REDIRECTS,
	MAX_PACK_COMPRESSED_BYTES,
	MAX_TOTAL_MANIFEST_COMPRESSED_BYTES,
	OVERLAY_SCHEMA_VERSION,
	overlayManifestSchema,
} from "../src/app/desktop/asset-overlay-contract.js";
import { AssetOverlayStore } from "./asset-overlay-store.js";
import {
	AssetOverlayCoordinator,
	isLoopbackOrLinkLocalHost,
	probeServerManifest,
	resolveSafePackUrl,
	type PackConverter,
} from "./asset-overlay-sync.js";

const directories: string[] = [];
const httpServers: Server[] = [];

function sha256Hex(content: string | Buffer): string {
	return createHash("sha256").update(content).digest("hex");
}

function makeServerEntry(
	overrides: Partial<LauncherServer> = {},
): LauncherServer {
	return {
		id: randomUUID(),
		name: "Custom Shard",
		contentPath: null,
		assetOverlay: { mode: "auto" },
		endpoint: { host: "shard.example.com", port: 9000 },
		...overrides,
	};
}

async function startLocalHttpServer(
	handler: (path: string) => {
		status: number;
		body: string | Buffer;
		contentType?: string;
	},
): Promise<{ origin: string; server: Server }> {
	const server = createServer((req, res) => {
		const result = handler(req.url ?? "/");
		res.statusCode = result.status;
		res.setHeader(
			"content-type",
			result.contentType ?? "application/octet-stream",
		);
		res.setHeader("content-length", String(Buffer.byteLength(result.body)));
		res.end(result.body);
	});
	await new Promise<void>((resolveListen) =>
		server.listen(0, "127.0.0.1", resolveListen),
	);
	httpServers.push(server);
	const address = server.address() as AddressInfo;
	return { origin: `http://127.0.0.1:${address.port}`, server };
}

async function makeTempStore(): Promise<AssetOverlayStore> {
	const dir = await mkdtemp(join(tmpdir(), "h3d-overlay-sync-"));
	directories.push(dir);
	const store = new AssetOverlayStore(dir);
	await store.load();
	return store;
}

const copyConverter: PackConverter = async (zipPath, outHbaPath) => {
	const raw = await readFile(zipPath);
	await writeFile(outHbaPath, raw);
};

afterEach(async () => {
	await Promise.all(
		httpServers
			.splice(0)
			.map(
				(server) =>
					new Promise<void>((resolveClose) =>
						server.close(() => resolveClose()),
					),
			),
	);
	await Promise.all(
		directories
			.splice(0)
			.map((dir) => rm(dir, { recursive: true, force: true })),
	);
});

describe("SSRF & URL validation", () => {
	it("identifies loopback and link-local hosts", () => {
		for (const local of [
			"localhost",
			"sub.localhost",
			"127.0.0.1",
			"127.9.8.7",
			"0.0.0.0",
			"169.254.169.254",
			"::1",
			"[::1]",
			"fe80::1",
			"::ffff:127.0.0.1",
		]) {
			expect(isLoopbackOrLinkLocalHost(local), local).toBe(true);
		}
		for (const pub of ["assets.example.com", "8.8.8.8", "203.0.113.5"]) {
			expect(isLoopbackOrLinkLocalHost(pub), pub).toBe(false);
		}
	});

	it("blocks public manifests from referencing loopback/link-local packs while allowing loopback dev servers", () => {
		expect(() =>
			resolveSafePackUrl(
				"https://public.example.com/manifest.json",
				"http://127.0.0.1:8080/pack.zip",
			),
		).toThrow(/local address/);
		expect(() =>
			resolveSafePackUrl(
				"https://public.example.com/manifest.json",
				"file:///etc/passwd",
			),
		).toThrow(/http:\/\/ or https:\/\//);

		expect(
			resolveSafePackUrl(
				"http://127.0.0.1:8080/manifest.json",
				"packs/core.zip",
			).href,
		).toBe("http://127.0.0.1:8080/packs/core.zip");
	});
});

describe("probeServerManifest", () => {
	it("skips HTTP fallback when auto HTTPS returns 404, but falls back on HTTPS transport failure", async () => {
		const calls: string[] = [];
		const mock404 = vi.fn<typeof fetch>(async (input) => {
			calls.push(String(input));
			return new Response("Not Found", { status: 404 });
		});
		const server = makeServerEntry({ assetOverlay: { mode: "auto" } });
		expect(await probeServerManifest(server, mock404)).toEqual({
			kind: "none",
		});
		expect(calls).toEqual([
			"https://shard.example.com/.well-known/ac-assets.json",
		]);

		const fallbackCalls: string[] = [];
		const validManifest = JSON.stringify({
			schema: OVERLAY_SCHEMA_VERSION,
			packs: [],
		});
		const mockFallback = vi.fn<typeof fetch>(async (input) => {
			const url = String(input);
			fallbackCalls.push(url);
			if (url.startsWith("https://")) throw new TypeError("TLS failed");
			return new Response(validManifest, {
				status: 200,
				headers: { "content-type": "application/json" },
			});
		});
		const found = await probeServerManifest(server, mockFallback);
		expect(found.kind).toBe("found");
		expect(fallbackCalls).toEqual([
			"https://shard.example.com/.well-known/ac-assets.json",
			"http://shard.example.com/.well-known/ac-assets.json",
		]);
	});

	it("reports explicit errors for unreachable custom manifest URLs", async () => {
		const mockFail = vi.fn<typeof fetch>(
			async () => new Response("Internal error", { status: 500 }),
		);
		const server = makeServerEntry({
			assetOverlay: {
				mode: "custom",
				manifestUrl: "https://cdn.example.com/manifest.json",
			},
		});
		const outcome = await probeServerManifest(server, mockFail);
		expect(outcome.kind).toBe("error");
	});
});

describe("AssetOverlayCoordinator", () => {
	it("downloads, verifies, caches, rolls over, reverts, and garbage-collects packs against a real HTTP server", async () => {
		const packCore = Buffer.from("synthetic-core-pack");
		const packRollupV1 = Buffer.from("synthetic-rollup-v1");
		const packRollupV2 = Buffer.from("synthetic-rollup-v2");
		const shaCore = sha256Hex(packCore);
		const shaV1 = sha256Hex(packRollupV1);
		const shaV2 = sha256Hex(packRollupV2);

		let activeManifest = {
			schema: OVERLAY_SCHEMA_VERSION,
			packs: [
				{ url: "packs/core.zip", sha256: shaCore, bytes: packCore.length },
				{
					url: "packs/rollup-v1.zip",
					sha256: shaV1,
					bytes: packRollupV1.length,
				},
			],
		};
		let downloads = 0;

		const { origin } = await startLocalHttpServer((path) => {
			if (path === "/manifest.json") {
				return {
					status: 200,
					body: JSON.stringify(activeManifest),
					contentType: "application/json",
				};
			}
			if (path === "/packs/core.zip") {
				downloads += 1;
				return { status: 200, body: packCore };
			}
			if (path === "/packs/rollup-v1.zip") {
				downloads += 1;
				return { status: 200, body: packRollupV1 };
			}
			if (path === "/packs/rollup-v2.zip") {
				downloads += 1;
				return { status: 200, body: packRollupV2 };
			}
			return { status: 404, body: "missing" };
		});

		const store = await makeTempStore();
		const coordinator = new AssetOverlayCoordinator({
			store,
			convertPack: copyConverter,
		});
		const server = makeServerEntry({
			endpoint: { host: "127.0.0.1", port: 9000 },
			assetOverlay: { mode: "custom", manifestUrl: `${origin}/manifest.json` },
		});

		// First sync downloads both packs and returns highest-precedence-first order [rollup-v1, core].
		const first = await coordinator.prepareForPlay({
			server,
			mode: "sync",
			signal: new AbortController().signal,
		});
		expect(first).toEqual({
			kind: "ready",
			overlayPaths: [store.packPath(shaV1), store.packPath(shaCore)],
		});
		expect(downloads).toBe(2);

		// Second sync hits cache with 0 downloads.
		const second = await coordinator.prepareForPlay({
			server,
			mode: "sync",
			signal: new AbortController().signal,
		});
		expect(second).toEqual(first);
		expect(downloads).toBe(2);

		// Server updates rollup-v1 -> rollup-v2: downloads only rollup-v2 and GCs rollup-v1.
		activeManifest = {
			schema: OVERLAY_SCHEMA_VERSION,
			packs: [
				{ url: "packs/core.zip", sha256: shaCore, bytes: packCore.length },
				{
					url: "packs/rollup-v2.zip",
					sha256: shaV2,
					bytes: packRollupV2.length,
				},
			],
		};
		coordinator.invalidateServer(server.id);
		const third = await coordinator.prepareForPlay({
			server,
			mode: "sync",
			signal: new AbortController().signal,
		});
		expect(third).toEqual({
			kind: "ready",
			overlayPaths: [store.packPath(shaV2), store.packPath(shaCore)],
		});
		expect(downloads).toBe(3);
		expect(await store.hasPack(shaV1)).toBe(false);
		expect(await store.hasPack(shaV2)).toBe(true);
		expect(await store.hasPack(shaCore)).toBe(true);

		// Explicit `use-cached` returns the last pinned set; `none` returns empty.
		expect(
			await coordinator.prepareForPlay({
				server,
				mode: "use-cached",
				signal: new AbortController().signal,
			}),
		).toEqual(third);
		expect(
			await coordinator.prepareForPlay({
				server,
				mode: "none",
				signal: new AbortController().signal,
			}),
		).toEqual({ kind: "ready", overlayPaths: [] });
	});

	it("rejects sha256 mismatches cleanly and reports canUseCached when prior cache exists", async () => {
		const goodPack = Buffer.from("good-pack");
		const goodSha = sha256Hex(goodPack);
		let serveBadBytes = false;

		const { origin } = await startLocalHttpServer((path) => {
			if (path === "/manifest.json") {
				return {
					status: 200,
					body: JSON.stringify({
						schema: OVERLAY_SCHEMA_VERSION,
						packs: [
							{
								url: serveBadBytes ? "packs/bad.zip" : "packs/good.zip",
								sha256: serveBadBytes ? "f".repeat(64) : goodSha,
								bytes: goodPack.length,
							},
						],
					}),
				};
			}
			return { status: 200, body: goodPack };
		});

		const store = await makeTempStore();
		const coordinator = new AssetOverlayCoordinator({
			store,
			convertPack: copyConverter,
		});
		const server = makeServerEntry({
			endpoint: { host: "127.0.0.1", port: 9001 },
			assetOverlay: { mode: "custom", manifestUrl: `${origin}/manifest.json` },
		});

		// Establish a working cache first.
		expect(
			(
				await coordinator.prepareForPlay({
					server,
					mode: "sync",
					signal: new AbortController().signal,
				})
			).kind,
		).toBe("ready");

		// Next sync hits a sha256 mismatch -> fails loudly with canUseCached = true and no corrupt file committed.
		serveBadBytes = true;
		coordinator.invalidateServer(server.id);
		const failed = await coordinator.prepareForPlay({
			server,
			mode: "sync",
			signal: new AbortController().signal,
		});
		expect(failed.kind).toBe("failed");
		if (failed.kind === "failed") {
			expect(failed.message).toMatch(/sha256 mismatch/);
			expect(failed.canUseCached).toBe(true);
		}
		expect(await store.hasPack("f".repeat(64))).toBe(false);
	});

	it("prioritizes selected server during background probe sweep and deduplicates with Play", async () => {
		const probedHosts: string[] = [];
		const mockFetch = vi.fn<typeof fetch>(async (input) => {
			const url = new URL(String(input));
			probedHosts.push(url.hostname);
			return new Response(
				JSON.stringify({ schema: OVERLAY_SCHEMA_VERSION, packs: [] }),
				{ status: 200 },
			);
		});
		const store = await makeTempStore();
		const coordinator = new AssetOverlayCoordinator({
			store,
			request: mockFetch,
			convertPack: copyConverter,
		});
		const first = makeServerEntry({
			endpoint: { host: "first.example.com", port: 9000 },
		});
		const selected = makeServerEntry({
			endpoint: { host: "selected.example.com", port: 9000 },
		});
		const disabled = makeServerEntry({
			endpoint: { host: "disabled.example.com", port: 9000 },
			assetOverlay: { mode: "disabled" },
		});

		await coordinator.startBackgroundProbes(
			[first, selected, disabled],
			selected.id,
			() => undefined,
		);
		expect(probedHosts[0]).toBe("selected.example.com");
		expect(probedHosts).not.toContain("disabled.example.com");
		expect(coordinator.probeStatuses()[disabled.id]).toEqual({
			kind: "disabled",
		});

		// Play reuses fresh probe without issuing another fetch.
		const countBeforePlay = mockFetch.mock.calls.length;
		const prepared = await coordinator.prepareForPlay({
			server: selected,
			mode: "sync",
			signal: new AbortController().signal,
		});
		expect(prepared).toEqual({ kind: "ready", overlayPaths: [] });
		expect(mockFetch.mock.calls.length).toBe(countBeforePlay);
	});

	it("rejects manifests exceeding the cumulative compressed size limit", () => {
		const packCount =
			Math.floor(
				MAX_TOTAL_MANIFEST_COMPRESSED_BYTES / MAX_PACK_COMPRESSED_BYTES,
			) + 1;
		const oversized = {
			schema: OVERLAY_SCHEMA_VERSION,
			packs: Array.from({ length: packCount }, (_, index) => ({
				url: `packs/part-${index}.zip`,
				sha256: "a".repeat(64),
				bytes: MAX_PACK_COMPRESSED_BYTES,
			})),
		};
		expect(overlayManifestSchema.safeParse(oversized).success).toBe(false);
	});

	it("blocks HTTP 302 redirects from public hosts to loopback addresses and caps redirect hops", async () => {
		const packBytes = Buffer.from("redirected-pack");
		const packSha = sha256Hex(packBytes);

		const redirectToLocal = vi.fn<typeof fetch>(async (input) => {
			const url = String(input);
			if (url.endsWith("/manifest.json")) {
				return new Response(
					JSON.stringify({
						schema: OVERLAY_SCHEMA_VERSION,
						packs: [
							{
								url: "packs/core.zip",
								sha256: packSha,
								bytes: packBytes.length,
							},
						],
					}),
					{ status: 200 },
				);
			}
			return new Response(null, {
				status: 302,
				headers: { location: "http://127.0.0.1:9999/secret" },
			});
		});

		const store = await makeTempStore();
		const coordinator = new AssetOverlayCoordinator({
			store,
			request: redirectToLocal,
			convertPack: copyConverter,
		});
		const server = makeServerEntry({
			assetOverlay: {
				mode: "custom",
				manifestUrl: "https://public.example.com/manifest.json",
			},
		});
		const blocked = await coordinator.prepareForPlay({
			server,
			mode: "sync",
			signal: new AbortController().signal,
		});
		expect(blocked.kind).toBe("failed");
		if (blocked.kind === "failed") {
			expect(blocked.message).toMatch(/local address/);
		}

		// Infinite redirect loop stops after MAX_HTTP_REDIRECTS hops.
		let hopCount = 0;
		const redirectLoop = vi.fn<typeof fetch>(async () => {
			hopCount += 1;
			return new Response(null, {
				status: 302,
				headers: {
					location: `https://public.example.com/loop-${hopCount}.json`,
				},
			});
		});
		const loopOutcome = await probeServerManifest(server, redirectLoop);
		expect(loopOutcome.kind).toBe("error");
		if (loopOutcome.kind === "error") {
			expect(loopOutcome.message).toMatch(/Too many HTTP redirects/);
		}
		expect(hopCount).toBe(MAX_HTTP_REDIRECTS + 1);
	});

	it("aborts stalled pack downloads after the idle timeout", async () => {
		const expectedBytes = 1024;
		const stalledFetch = vi.fn<typeof fetch>(async (input, init) => {
			const url = String(input);
			if (url.endsWith("/manifest.json")) {
				return new Response(
					JSON.stringify({
						schema: OVERLAY_SCHEMA_VERSION,
						packs: [
							{
								url: "packs/stalled.zip",
								sha256: "b".repeat(64),
								bytes: expectedBytes,
							},
						],
					}),
					{ status: 200 },
				);
			}
			const body = new ReadableStream<Uint8Array>({
				start(controller) {
					controller.enqueue(new Uint8Array([1, 2, 3, 4]));
					// Never enqueue remaining bytes or close until aborted.
					init?.signal?.addEventListener("abort", () => {
						controller.error(new Error("aborted"));
					});
				},
			});
			return new Response(body, {
				status: 200,
				headers: { "content-length": String(expectedBytes) },
			});
		});

		const store = await makeTempStore();
		const coordinator = new AssetOverlayCoordinator({
			store,
			request: stalledFetch,
			convertPack: copyConverter,
			packIdleTimeoutMs: 60,
		});
		const server = makeServerEntry({
			assetOverlay: {
				mode: "custom",
				manifestUrl: "https://cdn.example.com/manifest.json",
			},
		});
		const result = await coordinator.prepareForPlay({
			server,
			mode: "sync",
			signal: new AbortController().signal,
		});
		expect(result.kind).toBe("failed");
		if (result.kind === "failed") {
			expect(result.message).toMatch(/stalled/);
		}
	});

	it("isolates Play sync from background probe aborts and discards invalidated in-flight probes", async () => {
		let resolveFirstManifest!: (value: Response) => void;
		let callCount = 0;
		const slowFetch = vi.fn<typeof fetch>((input) => {
			const url = String(input);
			callCount += 1;
			if (callCount === 1) {
				return new Promise<Response>((resolve) => {
					resolveFirstManifest = resolve;
				});
			}
			if (url.endsWith("/v2.json")) {
				return Promise.resolve(
					new Response(
						JSON.stringify({ schema: OVERLAY_SCHEMA_VERSION, packs: [] }),
						{ status: 200 },
					),
				);
			}
			return Promise.resolve(new Response(null, { status: 404 }));
		});

		const store = await makeTempStore();
		const coordinator = new AssetOverlayCoordinator({
			store,
			request: slowFetch,
			convertPack: copyConverter,
		});
		const serverV1 = makeServerEntry({
			assetOverlay: {
				mode: "custom",
				manifestUrl: "https://cdn.example.com/v1.json",
			},
		});

		const bgPromise = coordinator.startBackgroundProbes(
			[serverV1],
			serverV1.id,
			() => undefined,
		);
		// Let background worker enter probeDeduplicated.
		await Promise.resolve();

		const playPromise = coordinator.prepareForPlay({
			server: serverV1,
			mode: "sync",
			signal: new AbortController().signal,
		});
		// Stopping background probes must NOT abort the active Play caller awaiting the shared probe.
		coordinator.stopBackgroundProbes();
		await bgPromise;

		resolveFirstManifest(
			new Response(
				JSON.stringify({ schema: OVERLAY_SCHEMA_VERSION, packs: [] }),
				{ status: 200 },
			),
		);
		expect(await playPromise).toEqual({ kind: "ready", overlayPaths: [] });
		expect(slowFetch).toHaveBeenCalledTimes(1);

		// Invalidating while editing manifest URL must fetch the updated manifest instead of reusing v1.
		coordinator.invalidateServer(serverV1.id);
		const serverV2 = {
			...serverV1,
			assetOverlay: {
				mode: "custom" as const,
				manifestUrl: "https://cdn.example.com/v2.json",
			},
		};
		const resV2 = await coordinator.prepareForPlay({
			server: serverV2,
			mode: "sync",
			signal: new AbortController().signal,
		});
		expect(resV2).toEqual({ kind: "ready", overlayPaths: [] });
		expect(slowFetch).toHaveBeenCalledTimes(2);
	});
});
