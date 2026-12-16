import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createWriteStream } from "node:fs";
import { rm } from "node:fs/promises";
import { isIP } from "node:net";
import { formatError } from "../src/lib/format-error.js";
import type { LauncherServer } from "../src/launcher/launcher-contract.js";
import { APP_OVERLAY_TUNING } from "../src/app/desktop/app-tuning.js";
import {
	MAX_ENTRIES_PER_PACK,
	MAX_ENTRY_UNCOMPRESSED_BYTES,
	MAX_HTTP_REDIRECTS,
	MAX_MANIFEST_BYTES,
	MAX_PACK_COMPRESSED_BYTES,
	MAX_PACK_UNCOMPRESSED_BYTES,
	overlayManifestSchema,
	type OverlayLaunchMode,
	type OverlayManifest,
	type OverlaySyncProgress,
	type ServerOverlayProbeMap,
	type ServerOverlayProbeStatus,
} from "../src/app/desktop/asset-overlay-contract.js";
import { clientServerScope } from "./client-profile-key.js";
import type { AssetOverlayStore } from "./asset-overlay-store.js";

const WELL_KNOWN_PATH = "/.well-known/ac-assets.json";

/** Result of resolving a server's overlay manifest. */
export type ManifestProbeOutcome =
	| { readonly kind: "disabled" }
	| { readonly kind: "none" }
	| {
			readonly kind: "found";
			readonly manifestUrl: string;
			readonly manifest: OverlayManifest;
	  }
	| { readonly kind: "error"; readonly message: string };

/** Result of preparing overlays for one server launch inside Electron main. */
export type PreparedOverlaysOutcome =
	| { readonly kind: "ready"; readonly overlayPaths: readonly string[] }
	| { readonly kind: "cancelled" }
	| {
			readonly kind: "failed";
			readonly message: string;
			readonly canUseCached: boolean;
	  };

/** Converts one verified `.zip` pack into an `.hba` file at `outputHbaPath`. */
export type PackConverter = (
	zipPath: string,
	outputHbaPath: string,
	signal: AbortSignal,
) => Promise<void>;

/**
 * Returns true for loopback, unspecified, or link-local hostnames/IPs so a public manifest
 * cannot redirect pack downloads at the user's local machine or link-local metadata services.
 */
export function isLoopbackOrLinkLocalHost(rawHost: string): boolean {
	const host = rawHost
		.trim()
		.toLowerCase()
		.replace(/^\[|\]$/g, "");
	if (host === "localhost" || host.endsWith(".localhost")) return true;
	const ipKind = isIP(host);
	if (ipKind === 4) {
		const octets = host.split(".").map(Number);
		return (
			octets[0] === 127 ||
			octets[0] === 0 ||
			(octets[0] === 169 && octets[1] === 254)
		);
	}
	if (ipKind === 6) {
		if (host === "::1" || host === "::" || host === "0:0:0:0:0:0:0:1")
			return true;
		if (
			host.startsWith("fe8") ||
			host.startsWith("fe9") ||
			host.startsWith("fea") ||
			host.startsWith("feb")
		)
			return true;
		if (host.startsWith("::ffff:")) {
			return isLoopbackOrLinkLocalHost(host.slice("::ffff:".length));
		}
	}
	return false;
}

/** Resolves and validates a pack URL relative to its fetched manifest URL. */
export function resolveSafePackUrl(manifestUrl: string, packUrl: string): URL {
	let base: URL;
	try {
		base = new URL(manifestUrl);
	} catch {
		throw new Error(`Invalid manifest base URL: ${manifestUrl}`);
	}
	let resolved: URL;
	try {
		resolved = new URL(packUrl, base);
	} catch {
		throw new Error(`Invalid overlay pack URL: ${packUrl}`);
	}
	if (resolved.protocol !== "http:" && resolved.protocol !== "https:") {
		throw new Error(
			`Overlay pack URL must use http:// or https://: ${resolved.href}`,
		);
	}
	if (
		!isLoopbackOrLinkLocalHost(base.hostname) &&
		isLoopbackOrLinkLocalHost(resolved.hostname)
	) {
		throw new Error(
			`Refusing pack URL targeting local address (${resolved.hostname}) from public manifest (${base.hostname}).`,
		);
	}
	return resolved;
}

/** Spawns the bundled Rust host binary's one-shot `overlay convert-pack` subcommand. */
export function convertPackWithHostBinary(
	hostBinaryPath: string,
): PackConverter {
	return (zipPath, outputHbaPath, signal) =>
		new Promise((resolvePromise, rejectPromise) => {
			if (signal.aborted) {
				rejectPromise(abortError());
				return;
			}
			const child = spawn(
				hostBinaryPath,
				[
					"overlay",
					"convert-pack",
					zipPath,
					outputHbaPath,
					"--max-uncompressed-bytes",
					String(MAX_PACK_UNCOMPRESSED_BYTES),
					"--max-entry-uncompressed-bytes",
					String(MAX_ENTRY_UNCOMPRESSED_BYTES),
					"--max-entries",
					String(MAX_ENTRIES_PER_PACK),
				],
				{ stdio: ["ignore", "pipe", "pipe"], windowsHide: true },
			);
			let stderr = "";
			child.stderr?.on("data", (chunk: Buffer | string) => {
				stderr += chunk.toString();
			});
			const onAbort = () => {
				child.kill();
				rejectPromise(abortError());
			};
			signal.addEventListener("abort", onAbort, { once: true });
			child.once("error", (error) => {
				signal.removeEventListener("abort", onAbort);
				rejectPromise(error);
			});
			child.once("exit", (code, exitSignal) => {
				signal.removeEventListener("abort", onAbort);
				if (signal.aborted) {
					rejectPromise(abortError());
					return;
				}
				if (code === 0) {
					resolvePromise();
					return;
				}
				const detail = stderr.trim();
				rejectPromise(
					new Error(
						detail.length > 0
							? detail
							: `Overlay pack conversion failed (code=${code ?? "none"}, signal=${exitSignal ?? "none"}).`,
					),
				);
			});
		});
}

function formatHostForUrl(host: string): string {
	const trimmed = host.trim();
	return trimmed.includes(":") && !trimmed.startsWith("[")
		? `[${trimmed}]`
		: trimmed;
}

function combineSignals(
	parent: AbortSignal | undefined,
	timeoutMs: number,
): AbortSignal {
	const timeout = AbortSignal.timeout(timeoutMs);
	return parent === undefined ? timeout : AbortSignal.any([parent, timeout]);
}

function abortError(): Error {
	const error = new Error("Overlay sync cancelled.");
	error.name = "AbortError";
	return error;
}

const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308]);

/**
 * Follows up to `MAX_HTTP_REDIRECTS` manually while re-validating every `Location` target against
 * `policyBaseUrl` so public endpoints cannot 302-redirect onto loopback or non-HTTP schemes.
 */
async function fetchWithSafeRedirects(options: {
	readonly initialUrl: string;
	readonly policyBaseUrl: string;
	readonly request: typeof fetch;
	readonly signal: AbortSignal;
	readonly headers?: Readonly<Record<string, string>>;
}): Promise<{ readonly response: Response; readonly finalUrl: string }> {
	let currentUrl = options.initialUrl;
	for (let hop = 0; hop <= MAX_HTTP_REDIRECTS; hop += 1) {
		const response = await options.request(currentUrl, {
			signal: options.signal,
			headers: options.headers,
			credentials: "omit",
			redirect: "manual",
		});
		if (!REDIRECT_STATUSES.has(response.status)) {
			return { response, finalUrl: response.url || currentUrl };
		}
		await response.body?.cancel().catch(() => undefined);
		if (hop === MAX_HTTP_REDIRECTS) {
			throw new Error(
				`Too many HTTP redirects (exceeded ${MAX_HTTP_REDIRECTS}) while fetching ${options.initialUrl}.`,
			);
		}
		const location = response.headers.get("location");
		if (location === null || location.trim().length === 0) {
			throw new Error(
				`HTTP ${response.status} redirect missing Location header (${currentUrl}).`,
			);
		}
		// Resolve relative Location against the current hop, then check safety against policyBaseUrl.
		const nextResolved = new URL(location, currentUrl);
		const safe = resolveSafePackUrl(options.policyBaseUrl, nextResolved.href);
		currentUrl = safe.href;
	}
	throw new Error(`Exceeded redirect limit for ${options.initialUrl}.`);
}

function isAbortError(error: unknown, signal?: AbortSignal): boolean {
	if (signal?.aborted) return true;
	return error instanceof Error && error.name === "AbortError";
}

async function readBoundedText(
	response: Response,
	maxBytes: number,
	signal?: AbortSignal,
): Promise<string> {
	const contentLength = response.headers.get("content-length");
	if (contentLength !== null) {
		const declared = Number(contentLength);
		if (Number.isFinite(declared) && declared > maxBytes) {
			throw new Error(
				`Overlay manifest exceeds maximum size of ${maxBytes} bytes.`,
			);
		}
	}
	if (response.body === null) return "";
	const reader = response.body.getReader();
	const chunks: Uint8Array[] = [];
	let total = 0;
	try {
		while (true) {
			if (signal?.aborted) throw abortError();
			const { done, value } = await reader.read();
			if (done) break;
			total += value.byteLength;
			if (total > maxBytes) {
				await reader.cancel();
				throw new Error(
					`Overlay manifest exceeds maximum size of ${maxBytes} bytes.`,
				);
			}
			chunks.push(value);
		}
	} finally {
		reader.releaseLock();
	}
	const combined = new Uint8Array(total);
	let offset = 0;
	for (const chunk of chunks) {
		combined.set(chunk, offset);
		offset += chunk.byteLength;
	}
	return new TextDecoder("utf-8", { fatal: true }).decode(combined);
}

function parseAndValidateManifest(
	rawText: string,
	finalUrl: string,
): OverlayManifest {
	let parsedJson: unknown;
	try {
		parsedJson = JSON.parse(rawText);
	} catch (error) {
		throw new Error(
			`Overlay manifest is not valid JSON: ${formatError(error)}`,
			{ cause: error },
		);
	}
	const manifest = overlayManifestSchema.parse(parsedJson);
	for (const pack of manifest.packs) {
		resolveSafePackUrl(finalUrl, pack.url);
	}
	return manifest;
}

/**
 * Resolves a server's overlay manifest according to its `assetOverlay` policy.
 *
 * - `disabled`: returns `{ kind: "disabled" }` without making any network requests.
 * - `custom`: fetches exact URL; any HTTP, JSON, schema, or SSRF failure returns `{ kind: "error" }`.
 * - `auto`: probes HTTPS then HTTP (only on transport/TLS failure, never on HTTP 404/403/410);
 *   absence or non-manifest responses resolve cleanly to `{ kind: "none" }`.
 */
export async function probeServerManifest(
	server: Pick<LauncherServer, "endpoint" | "assetOverlay">,
	request: typeof fetch,
	signal?: AbortSignal,
): Promise<ManifestProbeOutcome> {
	const policy = server.assetOverlay;
	if (policy.mode === "disabled") return { kind: "disabled" };

	if (policy.mode === "custom") {
		try {
			const { response, finalUrl } = await fetchWithSafeRedirects({
				initialUrl: policy.manifestUrl,
				policyBaseUrl: policy.manifestUrl,
				request,
				signal: combineSignals(
					signal,
					APP_OVERLAY_TUNING.manifestFetchTimeoutMs,
				),
				headers: { Accept: "application/json" },
			});
			if (!response.ok) {
				return {
					kind: "error",
					message: `Manifest request failed with HTTP ${response.status} (${policy.manifestUrl}).`,
				};
			}
			const text = await readBoundedText(response, MAX_MANIFEST_BYTES, signal);
			const manifest = parseAndValidateManifest(text, finalUrl);
			return { kind: "found", manifestUrl: finalUrl, manifest };
		} catch (error) {
			if (isAbortError(error, signal)) throw error;
			return {
				kind: "error",
				message: `Could not load asset overlay manifest: ${formatError(error)}`,
			};
		}
	}

	// Auto mode: try https://<host>/.well-known/ac-assets.json, falling back to http:// only on
	// transport/TLS errors (not HTTP 4xx/5xx responses).
	const hostUrl = formatHostForUrl(server.endpoint.host);
	const httpsUrl = `https://${hostUrl}${WELL_KNOWN_PATH}`;
	const httpUrl = `http://${hostUrl}${WELL_KNOWN_PATH}`;

	const tryAutoUrl = async (
		url: string,
	): Promise<
		| { readonly state: "found"; readonly outcome: ManifestProbeOutcome }
		| { readonly state: "http-miss" }
		| { readonly state: "transport-error" }
	> => {
		try {
			const { response, finalUrl } = await fetchWithSafeRedirects({
				initialUrl: url,
				policyBaseUrl: url,
				request,
				signal: combineSignals(
					signal,
					APP_OVERLAY_TUNING.wellKnownProbeTimeoutMs,
				),
				headers: { Accept: "application/json" },
			});
			if (!response.ok) return { state: "http-miss" };
			const text = await readBoundedText(response, MAX_MANIFEST_BYTES, signal);
			try {
				const manifest = parseAndValidateManifest(text, finalUrl);
				return {
					state: "found",
					outcome: { kind: "found", manifestUrl: finalUrl, manifest },
				};
			} catch {
				// Catch-all HTML or unrelated JSON on /.well-known in auto mode means no AC overlay.
				return { state: "http-miss" };
			}
		} catch {
			if (signal?.aborted) throw abortError();
			return { state: "transport-error" };
		}
	};

	const httpsAttempt = await tryAutoUrl(httpsUrl);
	if (httpsAttempt.state === "found") return httpsAttempt.outcome;
	if (httpsAttempt.state === "http-miss") return { kind: "none" };

	const httpAttempt = await tryAutoUrl(httpUrl);
	if (httpAttempt.state === "found") return httpAttempt.outcome;
	return { kind: "none" };
}

interface CachedProbeEntry {
	readonly fingerprint: string;
	readonly fetchedAt: number;
	readonly outcome: ManifestProbeOutcome;
}

function serverProbeFingerprint(
	server: Pick<LauncherServer, "endpoint" | "assetOverlay">,
): string {
	return JSON.stringify([server.endpoint.host, server.assetOverlay]);
}

async function downloadVerifiedPack(
	url: URL,
	manifestUrl: string,
	expectedSha256: string,
	expectedBytes: number,
	destinationPath: string,
	request: typeof fetch,
	onBytes: (deltaBytes: number) => void,
	signal: AbortSignal,
	idleTimeoutMs: number,
): Promise<void> {
	const stallAbort = new AbortController();
	let stalled = false;
	let idleTimer: ReturnType<typeof setTimeout> | null = null;
	const resetIdleTimer = () => {
		if (idleTimer !== null) clearTimeout(idleTimer);
		idleTimer = setTimeout(() => {
			stalled = true;
			stallAbort.abort();
		}, idleTimeoutMs);
	};
	const clearIdleTimer = () => {
		if (idleTimer !== null) {
			clearTimeout(idleTimer);
			idleTimer = null;
		}
	};
	const linkedSignal = AbortSignal.any([signal, stallAbort.signal]);
	resetIdleTimer();

	let response: Response;
	try {
		const fetched = await fetchWithSafeRedirects({
			initialUrl: url.href,
			policyBaseUrl: manifestUrl,
			request,
			signal: linkedSignal,
		});
		response = fetched.response;
	} catch (error) {
		clearIdleTimer();
		if (stalled && !signal.aborted) {
			throw new Error(
				`Overlay pack download stalled after ${idleTimeoutMs} ms (${url.href}).`,
				{ cause: error },
			);
		}
		throw error;
	}

	if (!response.ok) {
		clearIdleTimer();
		throw new Error(
			`Overlay pack download failed with HTTP ${response.status} (${url.href}).`,
		);
	}
	if (response.body === null) {
		clearIdleTimer();
		throw new Error(`Overlay pack response had no body (${url.href}).`);
	}
	const contentLength = response.headers.get("content-length");
	const hasContentEncoding = response.headers.get("content-encoding") !== null;
	if (contentLength !== null) {
		const declared = Number(contentLength);
		if (
			Number.isFinite(declared) &&
			(declared > MAX_PACK_COMPRESSED_BYTES ||
				(!hasContentEncoding && declared !== expectedBytes))
		) {
			clearIdleTimer();
			await response.body.cancel().catch(() => undefined);
			throw new Error(
				`Overlay pack size mismatch for ${url.href}: expected ${expectedBytes} bytes, server reported ${declared}.`,
			);
		}
	}

	const hash = createHash("sha256");
	const stream = createWriteStream(destinationPath);
	const reader = response.body.getReader();
	let received = 0;

	const writeChunk = (chunk: Uint8Array): Promise<void> =>
		new Promise((resolveWrite, rejectWrite) => {
			if (stream.write(chunk)) {
				resolveWrite();
				return;
			}
			const onDrain = () => {
				stream.off("error", onError);
				resolveWrite();
			};
			const onError = (error: Error) => {
				stream.off("drain", onDrain);
				rejectWrite(error);
			};
			stream.once("drain", onDrain);
			stream.once("error", onError);
		});

	try {
		while (true) {
			if (signal.aborted) throw abortError();
			resetIdleTimer();
			const { done, value } = await reader.read();
			if (done) break;
			resetIdleTimer();
			received += value.byteLength;
			if (received > MAX_PACK_COMPRESSED_BYTES || received > expectedBytes) {
				await reader.cancel();
				throw new Error(
					`Overlay pack ${url.href} exceeded declared size of ${expectedBytes} bytes.`,
				);
			}
			hash.update(value);
			await writeChunk(value);
			onBytes(value.byteLength);
		}
		await new Promise<void>((resolveEnd, rejectEnd) => {
			const onError = (error: Error) => rejectEnd(error);
			stream.once("error", onError);
			stream.end(() => {
				stream.off("error", onError);
				resolveEnd();
			});
		});
	} catch (error) {
		stream.destroy();
		if (stalled && !signal.aborted) {
			throw new Error(
				`Overlay pack download stalled after ${idleTimeoutMs} ms (${url.href}).`,
				{ cause: error },
			);
		}
		throw error;
	} finally {
		clearIdleTimer();
		reader.releaseLock();
	}

	if (received !== expectedBytes) {
		throw new Error(
			`Overlay pack ${url.href} truncated: expected ${expectedBytes} bytes, received ${received}.`,
		);
	}
	const actualSha = hash.digest("hex");
	if (actualSha !== expectedSha256.toLowerCase()) {
		throw new Error(
			`Overlay pack sha256 mismatch for ${url.href}: expected ${expectedSha256.toLowerCase()}, got ${actualSha}.`,
		);
	}
}

interface InFlightProbeEntry {
	readonly fingerprint: string;
	readonly controller: AbortController;
	readonly promise: Promise<ManifestProbeOutcome>;
}

function waitWithAbort<T>(
	promise: Promise<T>,
	signal: AbortSignal,
): Promise<T> {
	if (signal.aborted) return Promise.reject(abortError());
	return new Promise<T>((resolvePromise, rejectPromise) => {
		const onAbort = () => rejectPromise(abortError());
		signal.addEventListener("abort", onAbort, { once: true });
		promise.then(
			(value) => {
				signal.removeEventListener("abort", onAbort);
				resolvePromise(value);
			},
			(error) => {
				signal.removeEventListener("abort", onAbort);
				rejectPromise(error);
			},
		);
	});
}

/**
 * Coordinates Launcher background manifest probes and Play-time pack downloads/conversions.
 */
export class AssetOverlayCoordinator {
	readonly #store: AssetOverlayStore;
	readonly #request: typeof fetch;
	readonly #convertPack: PackConverter;
	readonly #now: () => number;
	readonly #packIdleTimeoutMs: number;
	readonly #probeCache = new Map<string, CachedProbeEntry>();
	readonly #inFlightProbes = new Map<string, InFlightProbeEntry>();
	readonly #probeStatuses = new Map<string, ServerOverlayProbeStatus>();
	#backgroundAbort: AbortController | null = null;

	constructor(options: {
		readonly store: AssetOverlayStore;
		readonly request?: typeof fetch;
		readonly convertPack: PackConverter;
		readonly now?: () => number;
		readonly packIdleTimeoutMs?: number;
	}) {
		this.#store = options.store;
		this.#request = options.request ?? fetch;
		this.#convertPack = options.convertPack;
		this.#now = options.now ?? Date.now;
		this.#packIdleTimeoutMs =
			options.packIdleTimeoutMs ?? APP_OVERLAY_TUNING.packDownloadIdleTimeoutMs;
	}

	/** Current snapshot of per-server probe statuses for Launcher UI rendering. */
	probeStatuses(): ServerOverlayProbeMap {
		return Object.fromEntries(this.#probeStatuses);
	}

	/** Clears cached and in-flight probe state for one server (for example after Edit Server). */
	invalidateServer(serverId: string): void {
		const inFlight = this.#inFlightProbes.get(serverId);
		if (inFlight !== undefined) {
			this.#inFlightProbes.delete(serverId);
			inFlight.controller.abort();
		}
		this.#probeCache.delete(serverId);
		this.#probeStatuses.delete(serverId);
	}

	/** Clears all cached and in-flight probe results (for example after Clear Cache). */
	invalidateAll(): void {
		for (const inFlight of this.#inFlightProbes.values()) {
			inFlight.controller.abort();
		}
		this.#inFlightProbes.clear();
		this.#probeCache.clear();
		this.#probeStatuses.clear();
	}

	/** Stops any active background Launcher probe sweep. */
	stopBackgroundProbes(): void {
		this.#backgroundAbort?.abort();
		this.#backgroundAbort = null;
	}

	/**
	 * Runs a one-shot low-concurrency probe sweep over saved servers, prioritized by
	 * `selectedServerId` first and then existing MRU order.
	 */
	async startBackgroundProbes(
		servers: readonly LauncherServer[],
		selectedServerId: string | null,
		onUpdate: (statuses: ServerOverlayProbeMap) => void,
	): Promise<void> {
		this.stopBackgroundProbes();
		const controller = new AbortController();
		this.#backgroundAbort = controller;

		const ordered = [...servers].sort((left, right) => {
			if (left.id === selectedServerId && right.id !== selectedServerId)
				return -1;
			if (right.id === selectedServerId && left.id !== selectedServerId)
				return 1;
			return 0;
		});

		const queue: LauncherServer[] = [];
		for (const server of ordered) {
			if (server.assetOverlay.mode === "disabled") {
				this.#probeStatuses.set(server.id, { kind: "disabled" });
				continue;
			}
			const cached = this.#freshCachedProbe(server);
			if (cached !== null) {
				this.#probeStatuses.set(
					server.id,
					await this.#projectProbeStatus(cached),
				);
				continue;
			}
			this.#probeStatuses.set(server.id, { kind: "idle" });
			queue.push(server);
		}
		onUpdate(this.probeStatuses());

		let cursor = 0;
		const worker = async (): Promise<void> => {
			while (!controller.signal.aborted) {
				const index = cursor++;
				if (index >= queue.length) return;
				const server = queue[index];
				this.#probeStatuses.set(server.id, { kind: "probing" });
				onUpdate(this.probeStatuses());
				try {
					const outcome = await this.#probeDeduplicated(
						server,
						controller.signal,
					);
					if (controller.signal.aborted) return;
					this.#probeStatuses.set(
						server.id,
						await this.#projectProbeStatus(outcome),
					);
					onUpdate(this.probeStatuses());
				} catch (error) {
					if (isAbortError(error, controller.signal)) return;
					this.#probeStatuses.set(server.id, {
						kind: "error",
						message: formatError(error),
					});
					onUpdate(this.probeStatuses());
				}
			}
		};

		const workers = Array.from(
			{
				length: Math.min(
					APP_OVERLAY_TUNING.backgroundProbeConcurrency,
					queue.length,
				),
			},
			() => worker(),
		);
		await Promise.all(workers);
	}

	/**
	 * Resolves, downloads, verifies, and converts any missing overlay packs for `server`
	 * prior to launching the client sidecar.
	 */
	async prepareForPlay(options: {
		readonly server: LauncherServer;
		readonly mode: OverlayLaunchMode;
		readonly onProgress?: (progress: OverlaySyncProgress) => void;
		readonly signal: AbortSignal;
		readonly protectedPaths?: ReadonlySet<string>;
	}): Promise<PreparedOverlaysOutcome> {
		const {
			server,
			mode,
			onProgress,
			signal,
			protectedPaths = new Set(),
		} = options;
		const scope = clientServerScope(server.endpoint);

		if (mode === "none") {
			return { kind: "ready", overlayPaths: [] };
		}

		if (mode === "use-cached") {
			const cachedPaths = await this.#store.resolveCachedOverlays(scope);
			if (cachedPaths === null) {
				return {
					kind: "failed",
					message:
						"No complete cached asset overlays are available for this server.",
					canUseCached: false,
				};
			}
			return { kind: "ready", overlayPaths: cachedPaths };
		}

		if (server.assetOverlay.mode === "disabled") {
			return { kind: "ready", overlayPaths: [] };
		}

		const canUseCached =
			(await this.#store.resolveCachedOverlays(scope)) !== null;

		onProgress?.({
			serverId: server.id,
			phase: "checking",
			packIndex: 0,
			packCount: 0,
			downloadedBytes: 0,
			totalBytes: 0,
		});

		let outcome: ManifestProbeOutcome;
		try {
			// Always re-fetch if the cached probe was an error so Retry genuinely retries.
			const cached = this.#freshCachedProbe(server);
			if (cached !== null && cached.kind !== "error") {
				outcome = cached;
			} else {
				outcome = await this.#probeDeduplicated(server, signal);
			}
		} catch (error) {
			if (isAbortError(error, signal)) return { kind: "cancelled" };
			return {
				kind: "failed",
				message: formatError(error),
				canUseCached,
			};
		}

		if (signal.aborted) return { kind: "cancelled" };

		if (outcome.kind === "disabled" || outcome.kind === "none") {
			this.#probeStatuses.set(
				server.id,
				await this.#projectProbeStatus(outcome),
			);
			return { kind: "ready", overlayPaths: [] };
		}

		if (outcome.kind === "error") {
			this.#probeStatuses.set(server.id, {
				kind: "error",
				message: outcome.message,
			});
			return {
				kind: "failed",
				message: outcome.message,
				canUseCached,
			};
		}

		const { manifest, manifestUrl } = outcome;
		const manifestSha256s = manifest.packs.map((pack) =>
			pack.sha256.toLowerCase(),
		);

		if (manifest.packs.length === 0) {
			await this.#store.setPinnedPacks(scope, [], protectedPaths);
			this.#probeStatuses.set(
				server.id,
				await this.#projectProbeStatus(outcome),
			);
			return { kind: "ready", overlayPaths: [] };
		}

		// Deduplicate missing packs by sha256 while preserving deterministic download order.
		const missingBySha = new Map<
			string,
			{ readonly url: URL; readonly sha256: string; readonly bytes: number }
		>();
		for (const pack of manifest.packs) {
			const sha = pack.sha256.toLowerCase();
			if (missingBySha.has(sha)) continue;
			if (await this.#store.hasPack(sha)) continue;
			missingBySha.set(sha, {
				url: resolveSafePackUrl(manifestUrl, pack.url),
				sha256: sha,
				bytes: pack.bytes,
			});
		}

		const missing = [...missingBySha.values()];
		if (missing.length > 0) {
			const totalBytes = missing.reduce((sum, pack) => sum + pack.bytes, 0);
			let downloadedBytes = 0;
			let completedCount = 0;
			let cursor = 0;
			const downloadAbort = new AbortController();
			const linkedSignal = AbortSignal.any([signal, downloadAbort.signal]);

			const runDownloadWorker = async (): Promise<void> => {
				while (!linkedSignal.aborted) {
					const index = cursor++;
					if (index >= missing.length) return;
					const pack = missing[index];
					const tmpZip = await this.#store.createTempPath(".zip");
					const tmpHba = await this.#store.createTempPath(".hba");
					try {
						onProgress?.({
							serverId: server.id,
							phase: "downloading",
							packIndex: completedCount + 1,
							packCount: missing.length,
							downloadedBytes,
							totalBytes,
						});
						await downloadVerifiedPack(
							pack.url,
							manifestUrl,
							pack.sha256,
							pack.bytes,
							tmpZip,
							this.#request,
							(delta) => {
								downloadedBytes += delta;
								onProgress?.({
									serverId: server.id,
									phase: "downloading",
									packIndex: Math.min(completedCount + 1, missing.length),
									packCount: missing.length,
									downloadedBytes,
									totalBytes,
								});
							},
							linkedSignal,
							this.#packIdleTimeoutMs,
						);
						onProgress?.({
							serverId: server.id,
							phase: "converting",
							packIndex: Math.min(completedCount + 1, missing.length),
							packCount: missing.length,
							downloadedBytes,
							totalBytes,
						});
						await this.#convertPack(tmpZip, tmpHba, linkedSignal);
						await this.#store.commitPack(pack.sha256, tmpHba);
						completedCount += 1;
					} catch (error) {
						downloadAbort.abort();
						throw error;
					} finally {
						await rm(tmpZip, { force: true }).catch(() => undefined);
						await rm(tmpHba, { force: true }).catch(() => undefined);
					}
				}
			};

			try {
				const workers = Array.from(
					{
						length: Math.min(
							APP_OVERLAY_TUNING.packDownloadConcurrency,
							missing.length,
						),
					},
					() => runDownloadWorker(),
				);
				await Promise.all(workers);
			} catch (error) {
				if (isAbortError(error, signal)) return { kind: "cancelled" };
				return {
					kind: "failed",
					message: formatError(error),
					canUseCached,
				};
			}
		}

		await this.#store.setPinnedPacks(scope, manifestSha256s, protectedPaths);
		this.#probeStatuses.set(server.id, await this.#projectProbeStatus(outcome));

		// Highest-precedence-first for --overlay CLI ordering, deduplicated by sha256.
		const overlayPaths: string[] = [];
		const seenMounted = new Set<string>();
		for (let index = manifestSha256s.length - 1; index >= 0; index -= 1) {
			const sha = manifestSha256s[index];
			if (seenMounted.has(sha)) continue;
			seenMounted.add(sha);
			overlayPaths.push(this.#store.packPath(sha));
		}
		return { kind: "ready", overlayPaths };
	}

	#freshCachedProbe(server: LauncherServer): ManifestProbeOutcome | null {
		const cached = this.#probeCache.get(server.id);
		if (cached === undefined) return null;
		if (cached.fingerprint !== serverProbeFingerprint(server)) return null;
		if (this.#now() - cached.fetchedAt > APP_OVERLAY_TUNING.probeCacheTtlMs)
			return null;
		return cached.outcome;
	}

	async #probeDeduplicated(
		server: LauncherServer,
		signal: AbortSignal,
	): Promise<ManifestProbeOutcome> {
		const fingerprint = serverProbeFingerprint(server);
		const existing = this.#inFlightProbes.get(server.id);
		if (existing !== undefined) {
			if (existing.fingerprint === fingerprint) {
				return waitWithAbort(existing.promise, signal);
			}
			this.#inFlightProbes.delete(server.id);
			existing.controller.abort();
		}
		const controller = new AbortController();
		const entry: InFlightProbeEntry = {
			fingerprint,
			controller,
			promise: probeServerManifest(server, this.#request, controller.signal)
				.then((outcome) => {
					if (this.#inFlightProbes.get(server.id) === entry) {
						this.#probeCache.set(server.id, {
							fingerprint,
							fetchedAt: this.#now(),
							outcome,
						});
					}
					return outcome;
				})
				.finally(() => {
					if (this.#inFlightProbes.get(server.id) === entry) {
						this.#inFlightProbes.delete(server.id);
					}
				}),
		};
		// Prevent unhandled rejection if every caller aborts before the shared probe finishes.
		void entry.promise.catch(() => undefined);
		this.#inFlightProbes.set(server.id, entry);
		return waitWithAbort(entry.promise, signal);
	}

	async #projectProbeStatus(
		outcome: ManifestProbeOutcome,
	): Promise<ServerOverlayProbeStatus> {
		switch (outcome.kind) {
			case "disabled":
				return { kind: "disabled" };
			case "none":
				return { kind: "none" };
			case "error":
				return { kind: "error", message: outcome.message };
			case "found": {
				const packs = outcome.manifest.packs;
				if (packs.length === 0) return { kind: "none" };
				let cachedPackCount = 0;
				let pendingDownloadBytes = 0;
				const seenPending = new Set<string>();
				for (const pack of packs) {
					const sha = pack.sha256.toLowerCase();
					if (await this.#store.hasPack(sha)) {
						cachedPackCount += 1;
					} else if (!seenPending.has(sha)) {
						seenPending.add(sha);
						pendingDownloadBytes += pack.bytes;
					}
				}
				return {
					kind: "ready",
					packCount: packs.length,
					cachedPackCount,
					pendingDownloadBytes,
				};
			}
		}
	}
}
