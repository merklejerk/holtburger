import { watch, type FSWatcher } from "node:fs";
import { readFile } from "node:fs/promises";
import {
	evaluatePluginCompatibility,
	HOST_PLUGIN_API,
	type PluginCompatibility,
	type PluginDiagnostics,
	type PluginLogEntry,
	type PluginManifest,
	type PluginRuntimeStatus,
	type PluginsSnapshot,
	type PluginSummary,
} from "../../src/app/plugins/plugin-manifest-contract.js";
import {
	PLUGIN_UI_COMMIT_MIN_INTERVAL_MS,
	PLUGIN_UI_MAX_SURFACES_PER_PLUGIN,
	PLUGIN_UI_SCHEMA_HASH,
	validatePluginSurfaceSpec,
	type PluginSurfaceSpec,
} from "../../src/app/plugins/plugin-ui-contract.js";
import {
	pluginChatFilterVerdictSchema,
	workerToMainMessageSchema,
	type MainToWorkerMessage,
	type PluginActiveSurfaceEntry,
	type PluginChatFilterLine,
	type PluginChatFilterVerdict,
	type PluginSurfaceUpdate,
	type PluginUiEvent,
	type WorkerToMainMessage,
} from "../../src/app/plugins/plugin-ipc-contract.js";
import type { PluginFetchImpl } from "./http-proxy.js";
import type { PluginMessagePortLike, PluginWorkerHost } from "./host-window.js";
import {
	executePluginWorkerRpc,
	type PluginLiveApiBridge,
	type PluginRpcMethod,
} from "./rpc.js";
import type { PluginStorageStore } from "./storage-store.js";
import {
	isPluginEffectivelyEnabled,
	type LoadedPluginRecord,
	type PluginStore,
} from "./store.js";
import { buildPluginWorkerSource } from "./worker-bootstrap.js";

export type { PluginLiveApiBridge };

/** Default Live API SemVer reported before a live client sidecar provides `/v1/info`. */
export const DEFAULT_HOST_LIVE_API_VERSION = "3.0.0";

const MAX_RECENT_LOGS = 80;
const LOG_SNAPSHOT_COALESCE_MS = 100;
const DEV_WATCH_DEBOUNCE_MS = 120;
const CHAT_FILTER_TIMEOUT_MS = 10;
const CHAT_FILTER_CIRCUIT_BREAKER_STRIKES = 5;
const OOM_CRASH_WINDOW_MS = 60_000;
const OOM_QUARANTINE_THRESHOLD = 3;

/** Active client session context supplied by Electron Main during a live game attempt. */
export interface PluginSessionBinding {
	readonly serverScope: string;
	readonly liveApi: PluginLiveApiBridge;
}

interface PluginSessionState {
	binding: PluginSessionBinding | null;
	inWorld: boolean;
	characterKey: string | null;
	hostLiveApiVersion: string;
	hostLiveApiSchemaHash: string | null;
	eventStreamActive: boolean;
}

function createIdleSessionState(): PluginSessionState {
	return {
		binding: null,
		inWorld: false,
		characterKey: null,
		hostLiveApiVersion: DEFAULT_HOST_LIVE_API_VERSION,
		hostLiveApiSchemaHash: null,
		eventStreamActive: false,
	};
}

interface PendingChatFilterRequest {
	readonly resolve: (rawVerdicts: readonly unknown[] | null) => void;
	readonly timer: ReturnType<typeof setTimeout>;
}

/**
 * Composite lifetime object owning every resource bound to one running plugin Worker.
 * Tearing down a worker always disposes this object atomically so no timer, port, or
 * subscription can leak across crash, reload, disable, or session detach.
 */
class ActiveWorkerRuntime {
	readonly port: PluginMessagePortLike;
	subscribedTopics = new Set<string>();
	readonly surfaces = new Map<string, PluginSurfaceSpec>();
	/** Surface IDs preserved across a hot reload until the replacement worker reports `ready`. */
	pendingReloadSurfaceIds: Set<string> | null = null;
	lastUiCommitAtMs = 0;
	readonly pendingUiCommits = new Map<
		string,
		{ readonly spec: PluginSurfaceSpec; readonly bytes: number }
	>();
	uiFlushTimer: ReturnType<typeof setTimeout> | null = null;
	chatFilterEnabled = false;
	chatFilterChannels = new Set<string>();
	nextChatFilterReqId = 1;
	readonly pendingChatFilters = new Map<number, PendingChatFilterRequest>();

	constructor(port: PluginMessagePortLike) {
		this.port = port;
	}

	post(message: MainToWorkerMessage, onError: (message: string) => void): void {
		try {
			this.port.postMessage(message);
		} catch (error: unknown) {
			onError(
				`Worker postMessage failed: ${error instanceof Error ? error.message : String(error)}`,
			);
		}
	}

	dispose(options: {
		readonly terminateHostWorker?: () => void;
		readonly clearSurfaces: boolean;
		readonly onSurfacesCleared: () => void;
	}): void {
		if (this.uiFlushTimer !== null) {
			clearTimeout(this.uiFlushTimer);
			this.uiFlushTimer = null;
		}
		this.pendingUiCommits.clear();
		for (const pending of this.pendingChatFilters.values()) {
			clearTimeout(pending.timer);
			// Resolve with `null` so teardown fails open without touching strike counters.
			pending.resolve(null);
		}
		this.pendingChatFilters.clear();
		options.terminateHostWorker?.();
		this.port.close();
		this.subscribedTopics.clear();
		this.chatFilterEnabled = false;
		this.chatFilterChannels.clear();
		if (options.clearSurfaces) {
			const hadSurfaces =
				this.surfaces.size > 0 ||
				(this.pendingReloadSurfaceIds !== null &&
					this.pendingReloadSurfaceIds.size > 0);
			this.surfaces.clear();
			this.pendingReloadSurfaceIds = null;
			if (hadSurfaces) {
				options.onSurfacesCleared();
			}
		}
	}
}

interface ManagedPluginState {
	loaded: LoadedPluginRecord;
	compatibility: PluginCompatibility;
	status: PluginRuntimeStatus;
	lastError: string | null;
	runtime: ActiveWorkerRuntime | null;
	lastUiCommitBytes: number | null;
	chatFilterStrikes: number;
	chatFilterTripped: boolean;
	lastChatFilterMs: number | null;
	reloadCount: number;
	storageBytes: number;
	schemaDriftWarning: string | null;
	recentLogs: PluginLogEntry[];
	devWatcher: FSWatcher | null;
	watchedDir: string | null;
	devReloadTimer: ReturnType<typeof setTimeout> | null;
	crashTimestamps: number[];
}

export interface PluginManagerOptions {
	readonly store: PluginStore;
	readonly storage: PluginStorageStore;
	readonly workerHost: PluginWorkerHost;
	readonly fetchImpl?: PluginFetchImpl;
	readonly onSnapshotChanged: (snapshot: PluginsSnapshot) => void;
	readonly onSurfaceUpdate: (update: PluginSurfaceUpdate) => void;
}

/**
 * Owns plugin admission, sandboxed Worker lifecycle, Live API RPC brokering, scoped KV storage,
 * allowlisted HTTPS proxy, dev folder watch/hot-reload, UI validation/throttling, and Tier-2
 * chat filter RPC dispatch.
 */
export class PluginManager {
	readonly #store: PluginStore;
	readonly #storage: PluginStorageStore;
	readonly #workerHost: PluginWorkerHost;
	readonly #fetchImpl: PluginFetchImpl | undefined;
	readonly #onSnapshotChanged: (snapshot: PluginsSnapshot) => void;
	readonly #onSurfaceUpdate: (update: PluginSurfaceUpdate) => void;

	readonly #plugins = new Map<string, ManagedPluginState>();
	readonly #devStateByPlugin = new Map<string, Map<string, unknown>>();
	#session: PluginSessionState = createIdleSessionState();
	#snapshotRevision = 0;
	#destroyed = false;
	#lifecycleTail: Promise<void> = Promise.resolve();
	#logSnapshotTimer: ReturnType<typeof setTimeout> | null = null;
	readonly #unlistenHost: (() => void)[] = [];

	constructor(options: PluginManagerOptions) {
		this.#store = options.store;
		this.#storage = options.storage;
		this.#workerHost = options.workerHost;
		this.#fetchImpl = options.fetchImpl;
		this.#onSnapshotChanged = options.onSnapshotChanged;
		this.#onSurfaceUpdate = options.onSurfaceUpdate;

		this.#unlistenHost.push(
			this.#workerHost.onWorkerError((pluginId, message) => {
				const entry = this.#plugins.get(pluginId);
				if (entry === undefined) return;
				this.#appendLog(entry, "error", message);
				entry.lastError = message;
				this.#emitSnapshot();
			}),
			this.#workerHost.onHostProcessGone((reason) => {
				void this.#enqueueLifecycle(() =>
					this.#handleSandboxProcessGone(reason),
				);
			}),
		);
	}

	#enqueueLifecycle<T>(op: () => Promise<T>): Promise<T> {
		const run = this.#lifecycleTail.then(
			() => op(),
			() => op(),
		);
		this.#lifecycleTail = run.then(
			() => undefined,
			() => undefined,
		);
		return run;
	}

	init(): Promise<void> {
		return this.#enqueueLifecycle(async () => {
			if (this.#destroyed) return;
			await this.#store.load();
			await this.#storage.ensureRoot();
			await this.#reloadRegistry();
		});
	}

	/** Returns every active surface spec currently mounted by running plugins (for initial HUD hydration). */
	listActiveSurfaces(): PluginActiveSurfaceEntry[] {
		const entries: PluginActiveSurfaceEntry[] = [];
		for (const state of this.#plugins.values()) {
			if (state.runtime === null || state.status !== "running") continue;
			for (const spec of state.runtime.surfaces.values()) {
				entries.push({ pluginId: state.loaded.record.id, spec });
			}
		}
		entries.sort(
			(a, b) =>
				a.pluginId.localeCompare(b.pluginId) ||
				a.spec.surfaceId.localeCompare(b.spec.surfaceId),
		);
		return entries;
	}

	snapshot(): PluginsSnapshot {
		const currentServerScope = this.#session.binding?.serverScope ?? null;
		const plugins: PluginSummary[] = [];
		for (const state of this.#plugins.values()) {
			const manifest = state.loaded.manifest;
			const approved = new Set(state.loaded.record.approvedDomains);
			const pendingDomains =
				manifest === null
					? []
					: manifest.network.filter((d) => !approved.has(d));
			const diagnostics: PluginDiagnostics = {
				lastUiCommitBytes: state.lastUiCommitBytes,
				lastChatFilterMs: state.lastChatFilterMs,
				chatFilterTripped: state.chatFilterTripped,
				reloadCount: state.reloadCount,
				storageBytes: state.storageBytes,
				schemaDriftWarning: state.schemaDriftWarning,
				recentLogs: state.recentLogs.slice(),
			};
			plugins.push({
				id: state.loaded.record.id,
				manifest,
				iconDataUrl: state.loaded.iconDataUrl,
				customIconDataUrls: { ...state.loaded.customIconDataUrls },
				origin: state.loaded.record.origin,
				effectiveEnabled: isPluginEffectivelyEnabled(
					state.loaded.record,
					currentServerScope,
				),
				pendingDomains,
				compatibility: state.compatibility,
				forceLoadUnsafe: state.loaded.record.forceLoadUnsafe,
				status: state.status,
				lastError: state.lastError,
				surfaces:
					state.runtime === null
						? []
						: Array.from(state.runtime.surfaces.values()).map((spec) => ({
								surfaceId: spec.surfaceId,
								mode: spec.mode,
								title: spec.title,
								defaultVisible: spec.defaultVisible ?? true,
							})),
				diagnostics,
			});
		}
		plugins.sort((a, b) => a.id.localeCompare(b.id));
		return {
			revision: this.#snapshotRevision,
			hostPluginApi: HOST_PLUGIN_API,
			hostLiveApi: this.#session.hostLiveApiVersion,
			currentServerScope,
			plugins,
		};
	}

	/** Attaches a live client sidecar session (plugins start once the character enters the world). */
	attachSession(session: PluginSessionBinding): Promise<void> {
		return this.#enqueueLifecycle(async () => {
			if (this.#destroyed) return;
			this.#session = {
				...createIdleSessionState(),
				binding: session,
			};
			await this.#refreshHostLiveApiInfo();
			await this.#reconcileAll();
		});
	}

	/** Updates authoritative lifecycle/character context from sidecar events. */
	updateClientContext(context: {
		readonly inWorld: boolean;
		readonly characterKey: string | null;
	}): Promise<void> {
		return this.#enqueueLifecycle(async () => {
			if (this.#destroyed) return;
			const changed =
				this.#session.inWorld !== context.inWorld ||
				this.#session.characterKey !== context.characterKey;
			this.#session.inWorld = context.inWorld;
			this.#session.characterKey = context.characterKey;
			if (!changed) return;
			if (
				this.#session.binding !== null &&
				this.#session.hostLiveApiSchemaHash === null
			) {
				await this.#refreshHostLiveApiInfo();
			}
			await this.#reconcileAll();
		});
	}

	/** Detaches the current client session and reconciles all plugins back to idle states. */
	detachSession(): Promise<void> {
		return this.#enqueueLifecycle(async () => {
			if (this.#destroyed) return;
			this.#session = createIdleSessionState();
			for (const state of this.#plugins.values()) {
				this.#stopPluginWorker(state, state.status, {
					terminateHostWorker: false,
				});
			}
			this.#workerHost.terminateAll();
			await this.#reconcileAll();
		});
	}

	/** Forwards one live `ApiEventEnvelope` from the sidecar pipe to subscribed Workers. */
	handleLiveApiEvent(envelope: unknown): void {
		const topic =
			typeof envelope === "object" &&
			envelope !== null &&
			"topic" in envelope &&
			typeof (envelope as { topic?: unknown }).topic === "string"
				? (envelope as { topic: string }).topic
				: null;
		if (topic === null) return;
		for (const state of this.#plugins.values()) {
			const runtime = state.runtime;
			if (runtime === null || state.status !== "running") continue;
			if (
				runtime.subscribedTopics.has("*") ||
				runtime.subscribedTopics.has(topic)
			) {
				this.#postToWorker(state, { kind: "api-event", envelope });
			}
		}
	}

	dispatchUiEvent(event: PluginUiEvent): void {
		const state = this.#plugins.get(event.pluginId);
		if (
			state === undefined ||
			state.runtime === null ||
			state.status !== "running"
		) {
			return;
		}
		this.#postToWorker(state, {
			kind: "ui-event",
			surfaceId: event.surfaceId,
			action: event.action,
			payload: event.payload,
		});
	}

	dispatchSlashCommand(pluginId: string, command: string, args: string): void {
		const state = this.#plugins.get(pluginId);
		if (
			state === undefined ||
			state.runtime === null ||
			state.status !== "running"
		) {
			return;
		}
		this.#postToWorker(state, { kind: "slash-command", command, args });
	}

	dispatchAction(pluginId: string, actionId: string): void {
		const state = this.#plugins.get(pluginId);
		if (
			state === undefined ||
			state.runtime === null ||
			state.status !== "running"
		) {
			return;
		}
		this.#postToWorker(state, { kind: "action", actionId });
	}

	/** Returns true when at least one running plugin has an active non-tripped Tier-2 chat filter. */
	hasActiveChatFilters(channel?: string, kind?: string): boolean {
		const normalizedChannel = channel?.trim().toLowerCase();
		const normalizedKind = kind?.trim().toLowerCase();
		for (const state of this.#plugins.values()) {
			const runtime = state.runtime;
			if (
				runtime === null ||
				state.status !== "running" ||
				!runtime.chatFilterEnabled ||
				state.chatFilterTripped
			) {
				continue;
			}
			if (
				(normalizedChannel === undefined && normalizedKind === undefined) ||
				runtime.chatFilterChannels.size === 0 ||
				(normalizedChannel !== undefined &&
					runtime.chatFilterChannels.has(normalizedChannel)) ||
				(normalizedKind !== undefined &&
					runtime.chatFilterChannels.has(normalizedKind))
			) {
				return true;
			}
		}
		return false;
	}

	/**
	 * Runs a batch of inbound chat lines through all registered Tier-2 plugin filters in plugin ID
	 * order. Enforces a 10 ms fail-open timeout and 5-strike circuit breaker per plugin.
	 */
	async filterChatLines(
		lines: readonly PluginChatFilterLine[],
	): Promise<PluginChatFilterVerdict[]> {
		const verdicts: PluginChatFilterVerdict[] = lines.map(() => ({
			action: "pass",
		}));
		if (lines.length === 0) return verdicts;

		const orderedPlugins = Array.from(this.#plugins.values()).sort((a, b) =>
			a.loaded.record.id.localeCompare(b.loaded.record.id),
		);

		for (const state of orderedPlugins) {
			const runtime = state.runtime;
			if (
				runtime === null ||
				state.status !== "running" ||
				!runtime.chatFilterEnabled ||
				state.chatFilterTripped
			) {
				continue;
			}
			const indices: number[] = [];
			const matchingLines: PluginChatFilterLine[] = [];
			for (let i = 0; i < lines.length; i += 1) {
				const line = lines[i];
				const channelLower = line.channel.toLowerCase();
				const kindLower = line.kind?.toLowerCase();
				if (
					runtime.chatFilterChannels.size === 0 ||
					runtime.chatFilterChannels.has(channelLower) ||
					(kindLower !== undefined && runtime.chatFilterChannels.has(kindLower))
				) {
					indices.push(i);
					matchingLines.push(line);
				}
			}
			if (matchingLines.length === 0) continue;

			const startedAt = performance.now();
			const pluginVerdicts = await this.#invokeChatFilterRpc(
				state,
				runtime,
				matchingLines,
			);
			if (state.runtime !== runtime) continue;
			state.lastChatFilterMs = Number(
				(performance.now() - startedAt).toFixed(2),
			);
			if (pluginVerdicts === null) continue;

			for (let j = 0; j < indices.length; j += 1) {
				const v = pluginVerdicts[j];
				if (v === undefined || v.action === "pass") continue;
				const idx = indices[j];
				if (verdicts[idx].action === "eat") continue;
				verdicts[idx] = v;
			}
		}

		return verdicts;
	}

	installFromZipFile(zipPath: string): Promise<PluginSummary> {
		return this.#enqueueLifecycle(async () => {
			const bytes = await readFile(zipPath);
			const { record } = await this.#store.installFromZipBuffer(bytes);
			const existed = this.#plugins.has(record.id);
			if (existed) {
				await this.#reloadPluginInternal(record.id);
			} else {
				await this.#reloadRegistry();
			}
			return this.#requireSummary(record.id);
		});
	}

	linkDevFolder(folderPath: string): Promise<PluginSummary> {
		return this.#enqueueLifecycle(async () => {
			const { record } = await this.#store.linkDevFolder(folderPath);
			const existed = this.#plugins.has(record.id);
			if (existed) {
				await this.#reloadPluginInternal(record.id);
			} else {
				await this.#reloadRegistry();
			}
			return this.#requireSummary(record.id);
		});
	}

	uninstall(
		pluginId: string,
		options?: { readonly deleteData?: boolean },
	): Promise<void> {
		return this.#enqueueLifecycle(async () => {
			const existing = this.#plugins.get(pluginId);
			if (existing !== undefined) {
				this.#stopDevWatcher(existing);
				this.#stopPluginWorker(existing, "disabled");
				this.#plugins.delete(pluginId);
			}
			this.#devStateByPlugin.delete(pluginId);
			await this.#store.uninstall(pluginId);
			if (options?.deleteData ?? true) {
				await this.#storage.removeAllForPlugin(pluginId);
			}
			await this.#syncEventStreamSubscription();
			this.#emitSnapshot();
		});
	}

	setEnabled(
		pluginId: string,
		enabled: boolean,
		scope: "global" | "server",
		serverScope: string | null = this.#session.binding?.serverScope ?? null,
	): Promise<void> {
		return this.#enqueueLifecycle(async () => {
			await this.#store.setEnabled(pluginId, enabled, scope, serverScope);
			await this.#reloadRegistry();
		});
	}

	approveDomains(pluginId: string, domains: readonly string[]): Promise<void> {
		return this.#enqueueLifecycle(async () => {
			await this.#store.approveDomains(pluginId, domains);
			await this.#reloadRegistry();
		});
	}

	setForceLoadUnsafe(
		pluginId: string,
		forceLoadUnsafe: boolean,
	): Promise<void> {
		return this.#enqueueLifecycle(async () => {
			await this.#store.setForceLoadUnsafe(pluginId, forceLoadUnsafe);
			await this.#reloadRegistry();
		});
	}

	reloadPlugin(pluginId: string): Promise<void> {
		return this.#enqueueLifecycle(() => this.#reloadPluginInternal(pluginId));
	}

	async #reloadPluginInternal(pluginId: string): Promise<void> {
		if (this.#destroyed) return;
		const state = this.#plugins.get(pluginId);
		if (state === undefined) return;
		const fresh = await this.#store.loadRecord(pluginId);
		if (fresh !== null) {
			state.loaded = fresh;
		}
		state.storageBytes = await this.#storage.usageBytes(pluginId);
		this.#syncDevWatcher(state);
		state.crashTimestamps = [];
		state.chatFilterStrikes = 0;
		state.chatFilterTripped = false;
		state.lastError = null;
		const previousSurfaceIds = new Set<string>([
			...(state.runtime?.surfaces.keys() ?? []),
			...(state.runtime?.pendingReloadSurfaceIds ?? []),
		]);
		this.#stopPluginWorker(state, "stopped", {
			preserveSurfacesForReload: previousSurfaceIds.size > 0,
		});
		state.reloadCount += 1;
		await this.#reconcileOne(state);
		if (previousSurfaceIds.size > 0) {
			if (state.runtime !== null && state.status === "running") {
				state.runtime.pendingReloadSurfaceIds = previousSurfaceIds;
			} else {
				this.#onSurfaceUpdate({
					kind: "remove",
					pluginId,
					surfaceId: null,
				});
			}
		}
		await this.#syncEventStreamSubscription();
		this.#emitSnapshot();
	}

	async openDevTools(): Promise<void> {
		await this.#workerHost.openDevTools();
	}

	destroy(): void {
		this.#destroyed = true;
		if (this.#logSnapshotTimer !== null) {
			clearTimeout(this.#logSnapshotTimer);
			this.#logSnapshotTimer = null;
		}
		for (const unlisten of this.#unlistenHost.splice(0)) unlisten();
		for (const state of this.#plugins.values()) {
			this.#stopDevWatcher(state);
			this.#stopPluginWorker(state, "stopped");
		}
		this.#plugins.clear();
		this.#devStateByPlugin.clear();
		this.#session = createIdleSessionState();
		this.#workerHost.destroy();
	}

	#requireSummary(pluginId: string): PluginSummary {
		const found = this.snapshot().plugins.find((p) => p.id === pluginId);
		if (found === undefined) {
			throw new Error(`Plugin '${pluginId}' failed to load into registry`);
		}
		return found;
	}

	async #refreshHostLiveApiInfo(): Promise<void> {
		const binding = this.#session.binding;
		if (binding === null) return;
		try {
			const rawInfo = (await binding.liveApi.query({ kind: "info" })) as {
				apiVersion?: unknown;
				schemaHash?: unknown;
			};
			if (typeof rawInfo?.apiVersion === "string") {
				this.#session.hostLiveApiVersion = rawInfo.apiVersion;
			}
			if (typeof rawInfo?.schemaHash === "string") {
				this.#session.hostLiveApiSchemaHash = rawInfo.schemaHash;
			}
		} catch {
			// Info may not be ready until login completes; re-checked on lifecycle transitions.
		}
	}

	async #reloadRegistry(): Promise<void> {
		const loadedList = await this.#store.loadAllRecords();
		const seen = new Set<string>();
		for (const loaded of loadedList) {
			seen.add(loaded.record.id);
			const existing = this.#plugins.get(loaded.record.id);
			if (existing !== undefined) {
				existing.loaded = loaded;
				existing.storageBytes = await this.#storage.usageBytes(
					loaded.record.id,
				);
				this.#syncDevWatcher(existing);
			} else {
				const storageBytes = await this.#storage.usageBytes(loaded.record.id);
				const next: ManagedPluginState = {
					loaded,
					compatibility: { kind: "compatible" },
					status: "stopped",
					lastError: loaded.manifestError,
					runtime: null,
					lastUiCommitBytes: null,
					chatFilterStrikes: 0,
					chatFilterTripped: false,
					lastChatFilterMs: null,
					reloadCount: 0,
					storageBytes,
					schemaDriftWarning: null,
					recentLogs: [],
					devWatcher: null,
					watchedDir: null,
					devReloadTimer: null,
					crashTimestamps: [],
				};
				this.#plugins.set(loaded.record.id, next);
				this.#syncDevWatcher(next);
			}
		}
		for (const [id, state] of Array.from(this.#plugins.entries())) {
			if (!seen.has(id)) {
				this.#stopDevWatcher(state);
				this.#stopPluginWorker(state, "disabled");
				this.#devStateByPlugin.delete(id);
				this.#plugins.delete(id);
			}
		}
		await this.#reconcileAll();
	}

	async #reconcileAll(): Promise<void> {
		for (const state of this.#plugins.values()) {
			await this.#reconcileOne(state);
		}
		await this.#syncEventStreamSubscription();
		this.#emitSnapshot();
	}

	async #reconcileOne(state: ManagedPluginState): Promise<void> {
		const { record, manifest, manifestError } = state.loaded;
		if (manifest === null) {
			this.#stopPluginWorker(state, "crashed");
			state.lastError = manifestError ?? "Invalid manifest.json";
			return;
		}

		state.compatibility = evaluatePluginCompatibility(
			manifest,
			this.#session.hostLiveApiVersion,
			HOST_PLUGIN_API,
		);
		state.schemaDriftWarning = this.#computeSchemaDriftWarning(manifest);

		const serverScope = this.#session.binding?.serverScope ?? null;
		const enabled = isPluginEffectivelyEnabled(record, serverScope);
		if (!enabled) {
			this.#stopPluginWorker(state, "disabled");
			return;
		}

		if (state.status === "quarantined") {
			return;
		}

		const approved = new Set(record.approvedDomains);
		const hasPendingDomains = manifest.network.some((d) => !approved.has(d));
		if (hasPendingDomains) {
			this.#stopPluginWorker(state, "needs-network-approval");
			return;
		}

		if (
			state.compatibility.kind === "incompatible" &&
			!record.forceLoadUnsafe
		) {
			this.#stopPluginWorker(state, "incompatible");
			state.lastError = state.compatibility.reason;
			return;
		}

		const shouldRun = this.#session.binding !== null && this.#session.inWorld;
		if (!shouldRun) {
			this.#stopPluginWorker(state, "stopped");
			return;
		}

		if (state.runtime !== null && state.status === "running") {
			return;
		}

		await this.#startPluginWorker(state, manifest);
	}

	#computeSchemaDriftWarning(manifest: PluginManifest): string | null {
		if (manifest.devSchemaHashes === undefined) {
			return null;
		}
		const diffs: string[] = [];
		if (
			manifest.devSchemaHashes.liveApiSchemaHash !== undefined &&
			this.#session.hostLiveApiSchemaHash !== null &&
			manifest.devSchemaHashes.liveApiSchemaHash !==
				this.#session.hostLiveApiSchemaHash
		) {
			diffs.push("Live API schema hash changed");
		}
		if (
			manifest.devSchemaHashes.pluginUiSchemaHash !== undefined &&
			manifest.devSchemaHashes.pluginUiSchemaHash !== PLUGIN_UI_SCHEMA_HASH
		) {
			diffs.push("Plugin UI schema hash changed");
		}
		return diffs.length > 0
			? `${diffs.join("; ")} — regenerate holtburger-plugin.d.ts`
			: null;
	}

	async #startPluginWorker(
		state: ManagedPluginState,
		manifest: PluginManifest,
	): Promise<void> {
		try {
			const userSource = await this.#store.readEntrySource(
				state.loaded.record,
				manifest,
			);
			const workerSource = buildPluginWorkerSource(userSource, {
				pluginId: manifest.id,
				pluginVersion: manifest.version,
				pluginApi: HOST_PLUGIN_API,
				liveApi: this.#session.hostLiveApiVersion,
				liveApiSchemaHash: this.#session.hostLiveApiSchemaHash,
				pluginUiSchemaHash: PLUGIN_UI_SCHEMA_HASH,
			});
			const port = await this.#workerHost.spawnWorker(
				manifest.id,
				workerSource,
			);
			if (this.#destroyed) {
				port.close();
				this.#workerHost.terminateWorker(manifest.id);
				return;
			}
			const runtime = new ActiveWorkerRuntime(port);
			state.runtime = runtime;
			state.status = "running";
			state.lastError = null;
			port.onMessage((raw) => {
				if (state.runtime !== runtime) return;
				void this.#handleWorkerMessage(state, runtime, raw).catch(
					(error: unknown) => {
						this.#appendLog(
							state,
							"error",
							`Plugin message handling error: ${error instanceof Error ? error.message : String(error)}`,
						);
					},
				);
			});
		} catch (error: unknown) {
			this.#stopPluginWorker(state, "crashed");
			state.lastError = error instanceof Error ? error.message : String(error);
			this.#appendLog(state, "error", state.lastError);
		}
	}

	#stopPluginWorker(
		state: ManagedPluginState,
		nextStatus: PluginRuntimeStatus,
		options?: {
			readonly preserveSurfacesForReload?: boolean;
			readonly terminateHostWorker?: boolean;
		},
	): void {
		const runtime = state.runtime;
		state.runtime = null;
		state.status = nextStatus;
		if (runtime !== null) {
			const pluginId = state.loaded.record.id;
			runtime.dispose({
				terminateHostWorker:
					options?.terminateHostWorker === false
						? undefined
						: () => this.#workerHost.terminateWorker(pluginId),
				clearSurfaces: !(options?.preserveSurfacesForReload ?? false),
				onSurfacesCleared: () =>
					this.#onSurfaceUpdate({
						kind: "remove",
						pluginId,
						surfaceId: null,
					}),
			});
		}
	}

	async #handleWorkerMessage(
		state: ManagedPluginState,
		runtime: ActiveWorkerRuntime,
		raw: unknown,
	): Promise<void> {
		let msg: WorkerToMainMessage;
		try {
			msg = workerToMainMessageSchema.parse(raw);
		} catch (error: unknown) {
			this.#appendLog(
				state,
				"warn",
				`Rejected malformed message from plugin: ${error instanceof Error ? error.message : String(error)}`,
			);
			return;
		}

		switch (msg.kind) {
			case "ready": {
				if (runtime.pendingReloadSurfaceIds !== null) {
					const pluginId = state.loaded.record.id;
					for (const staleId of runtime.pendingReloadSurfaceIds) {
						if (
							!runtime.surfaces.has(staleId) &&
							!runtime.pendingUiCommits.has(staleId)
						) {
							this.#onSurfaceUpdate({
								kind: "remove",
								pluginId,
								surfaceId: staleId,
							});
						}
					}
					runtime.pendingReloadSurfaceIds = null;
				}
				this.#emitSnapshot();
				return;
			}
			case "init-error": {
				this.#appendLog(state, "error", msg.message);
				this.#stopPluginWorker(state, "crashed");
				state.lastError = msg.message;
				await this.#syncEventStreamSubscription();
				this.#emitSnapshot();
				return;
			}
			case "log":
				this.#appendLog(state, msg.level, msg.message);
				this.#scheduleLogSnapshot();
				return;
			case "subscribe-topics":
				runtime.subscribedTopics = new Set(msg.topics);
				await this.#syncEventStreamSubscription();
				return;
			case "register-chat-filter":
				runtime.chatFilterEnabled = msg.enabled;
				runtime.chatFilterChannels = new Set(msg.channels);
				return;
			case "filter-chat-reply": {
				const pending = runtime.pendingChatFilters.get(msg.reqId);
				if (pending === undefined) return;
				runtime.pendingChatFilters.delete(msg.reqId);
				clearTimeout(pending.timer);
				pending.resolve(msg.verdicts);
				return;
			}
			case "ui-set-surface":
				this.#handleUiCommit(state, runtime, msg.surface);
				return;
			case "ui-remove-surface":
				runtime.pendingUiCommits.delete(msg.surfaceId);
				if (runtime.surfaces.delete(msg.surfaceId)) {
					this.#onSurfaceUpdate({
						kind: "remove",
						pluginId: state.loaded.record.id,
						surfaceId: msg.surfaceId,
					});
					this.#emitSnapshot();
				}
				return;
			case "rpc":
				await this.#handleWorkerRpc(
					state,
					runtime,
					msg.reqId,
					msg.method,
					msg.params,
				);
				return;
		}
	}

	#handleUiCommit(
		state: ManagedPluginState,
		runtime: ActiveWorkerRuntime,
		rawSurface: unknown,
	): void {
		let validated: { readonly spec: PluginSurfaceSpec; readonly bytes: number };
		try {
			validated = validatePluginSurfaceSpec(rawSurface);
		} catch (error: unknown) {
			const message = error instanceof Error ? error.message : String(error);
			this.#appendLog(state, "error", `Rejected UI commit: ${message}`);
			this.#emitSnapshot();
			return;
		}

		if (
			!runtime.surfaces.has(validated.spec.surfaceId) &&
			runtime.surfaces.size >= PLUGIN_UI_MAX_SURFACES_PER_PLUGIN
		) {
			this.#appendLog(
				state,
				"error",
				`Surface limit exceeded (max ${PLUGIN_UI_MAX_SURFACES_PER_PLUGIN} surfaces per plugin)`,
			);
			return;
		}

		const now = Date.now();
		const elapsed = now - runtime.lastUiCommitAtMs;
		if (elapsed >= PLUGIN_UI_COMMIT_MIN_INTERVAL_MS) {
			this.#commitSurfaceNow(
				state,
				runtime,
				validated.spec,
				validated.bytes,
				now,
			);
			return;
		}
		runtime.pendingUiCommits.set(validated.spec.surfaceId, validated);
		if (runtime.uiFlushTimer === null) {
			const delay = Math.max(1, PLUGIN_UI_COMMIT_MIN_INTERVAL_MS - elapsed);
			runtime.uiFlushTimer = setTimeout(() => {
				runtime.uiFlushTimer = null;
				if (state.runtime !== runtime) return;
				const flushNow = Date.now();
				for (const item of runtime.pendingUiCommits.values()) {
					this.#commitSurfaceNow(
						state,
						runtime,
						item.spec,
						item.bytes,
						flushNow,
					);
				}
				runtime.pendingUiCommits.clear();
			}, delay);
		}
	}

	#commitSurfaceNow(
		state: ManagedPluginState,
		runtime: ActiveWorkerRuntime,
		spec: PluginSurfaceSpec,
		bytes: number,
		now: number,
	): void {
		const isNewSurface = !runtime.surfaces.has(spec.surfaceId);
		runtime.surfaces.set(spec.surfaceId, spec);
		runtime.lastUiCommitAtMs = now;
		state.lastUiCommitBytes = bytes;
		this.#onSurfaceUpdate({
			kind: "upsert",
			pluginId: state.loaded.record.id,
			spec,
		});
		if (isNewSurface) {
			this.#emitSnapshot();
		}
	}

	async #handleWorkerRpc(
		state: ManagedPluginState,
		runtime: ActiveWorkerRuntime,
		reqId: number,
		method: PluginRpcMethod,
		params: unknown,
	): Promise<void> {
		try {
			const value = await executePluginWorkerRpc(
				{
					record: state.loaded.record,
					store: this.#store,
					storage: this.#storage,
					storageContext: {
						serverScope: this.#session.binding?.serverScope ?? null,
						characterKey: this.#session.characterKey,
					},
					devStateByPlugin: this.#devStateByPlugin,
					fetchImpl: this.#fetchImpl,
					requireLiveApi: () => this.#requireLiveApi(),
					onStorageBytesChanged: (totalBytes) => {
						if (state.runtime !== runtime) return;
						state.storageBytes = totalBytes;
					},
				},
				method,
				params,
			);
			if (state.runtime !== runtime) return;
			runtime.post({ kind: "rpc-reply", reqId, ok: true, value }, (errMsg) => {
				this.#appendLog(state, "error", errMsg);
			});
		} catch (error: unknown) {
			if (state.runtime !== runtime) return;
			const code =
				typeof error === "object" &&
				error !== null &&
				"code" in error &&
				typeof (error as { code?: unknown }).code === "string"
					? (error as { code: string }).code
					: "internal";
			const message = error instanceof Error ? error.message : String(error);
			runtime.post(
				{
					kind: "rpc-reply",
					reqId,
					ok: false,
					error: { code, message },
				},
				(errMsg) => {
					this.#appendLog(state, "error", errMsg);
				},
			);
		}
	}

	#requireLiveApi(): PluginLiveApiBridge {
		if (this.#session.binding === null) {
			const error = new Error("Client session is not active") as Error & {
				code?: string;
			};
			error.code = "runtime_unavailable";
			throw error;
		}
		return this.#session.binding.liveApi;
	}

	#invokeChatFilterRpc(
		state: ManagedPluginState,
		runtime: ActiveWorkerRuntime,
		lines: readonly PluginChatFilterLine[],
	): Promise<PluginChatFilterVerdict[] | null> {
		const reqId = runtime.nextChatFilterReqId++;
		return new Promise((resolve) => {
			const timer = setTimeout(() => {
				runtime.pendingChatFilters.delete(reqId);
				state.chatFilterStrikes += 1;
				this.#appendLog(
					state,
					"warn",
					`Chat filter timed out after ${CHAT_FILTER_TIMEOUT_MS}ms (strike ${state.chatFilterStrikes}/${CHAT_FILTER_CIRCUIT_BREAKER_STRIKES})`,
				);
				if (state.chatFilterStrikes >= CHAT_FILTER_CIRCUIT_BREAKER_STRIKES) {
					state.chatFilterTripped = true;
					this.#appendLog(
						state,
						"error",
						"Chat filter disabled by circuit breaker after repeated timeouts",
					);
				}
				this.#emitSnapshot();
				resolve(null);
			}, CHAT_FILTER_TIMEOUT_MS);

			runtime.pendingChatFilters.set(reqId, {
				timer,
				resolve: (rawVerdicts) => {
					if (rawVerdicts === null) {
						resolve(null);
						return;
					}
					const parsed: PluginChatFilterVerdict[] = [];
					for (let i = 0; i < lines.length; i += 1) {
						const check = pluginChatFilterVerdictSchema.safeParse(
							rawVerdicts[i],
						);
						parsed.push(check.success ? check.data : { action: "pass" });
					}
					state.chatFilterStrikes = 0;
					resolve(parsed);
				},
			});

			this.#postToWorker(state, { kind: "filter-chat", reqId, lines });
		});
	}

	async #syncEventStreamSubscription(): Promise<void> {
		const binding = this.#session.binding;
		if (binding === null) return;
		const needed = Array.from(this.#plugins.values()).some(
			(s) =>
				s.status === "running" &&
				s.runtime !== null &&
				s.runtime.subscribedTopics.size > 0,
		);
		if (needed === this.#session.eventStreamActive) return;
		try {
			await binding.liveApi.setEventStreamEnabled(needed);
			this.#session.eventStreamActive = needed;
		} catch {
			// Sidecar may be shutting down.
		}
	}

	#syncDevWatcher(state: ManagedPluginState): void {
		const shouldWatch = state.loaded.record.origin.kind === "dev-folder";
		if (!shouldWatch) {
			this.#stopDevWatcher(state);
			return;
		}
		const folderPath = state.loaded.rootDir;
		if (state.devWatcher !== null && state.watchedDir === folderPath) return;
		this.#stopDevWatcher(state);
		try {
			state.devWatcher = watch(folderPath, { recursive: false }, () => {
				if (state.devReloadTimer !== null) {
					clearTimeout(state.devReloadTimer);
				}
				state.devReloadTimer = setTimeout(() => {
					state.devReloadTimer = null;
					void this.reloadPlugin(state.loaded.record.id);
				}, DEV_WATCH_DEBOUNCE_MS);
			});
			state.watchedDir = folderPath;
		} catch (error: unknown) {
			this.#appendLog(
				state,
				"warn",
				`Could not watch dev folder: ${error instanceof Error ? error.message : String(error)}`,
			);
		}
	}

	#stopDevWatcher(state: ManagedPluginState): void {
		if (state.devReloadTimer !== null) {
			clearTimeout(state.devReloadTimer);
			state.devReloadTimer = null;
		}
		if (state.devWatcher !== null) {
			state.devWatcher.close();
			state.devWatcher = null;
		}
		state.watchedDir = null;
	}

	async #handleSandboxProcessGone(reason: string): Promise<void> {
		const now = Date.now();
		for (const state of this.#plugins.values()) {
			if (state.status !== "running") continue;
			state.crashTimestamps = state.crashTimestamps
				.filter((ts) => now - ts < OOM_CRASH_WINDOW_MS)
				.concat(now);
			this.#appendLog(
				state,
				"error",
				`Plugin sandbox process stopped (${reason})`,
			);
			if (state.crashTimestamps.length >= OOM_QUARANTINE_THRESHOLD) {
				this.#stopPluginWorker(state, "quarantined", {
					terminateHostWorker: false,
				});
				state.lastError = `Quarantined after ${OOM_QUARANTINE_THRESHOLD} sandbox crashes in 60s (${reason})`;
			} else {
				this.#stopPluginWorker(state, "stopped", {
					preserveSurfacesForReload: true,
					terminateHostWorker: false,
				});
			}
		}
		await this.#reconcileAll();
	}

	#postToWorker(state: ManagedPluginState, message: MainToWorkerMessage): void {
		state.runtime?.post(message, (errMessage) => {
			this.#appendLog(state, "error", errMessage);
		});
	}

	#appendLog(
		state: ManagedPluginState,
		level: PluginLogEntry["level"],
		message: string,
	): void {
		state.recentLogs.push({ timestampMs: Date.now(), level, message });
		if (state.recentLogs.length > MAX_RECENT_LOGS) {
			state.recentLogs.splice(0, state.recentLogs.length - MAX_RECENT_LOGS);
		}
	}

	#scheduleLogSnapshot(): void {
		if (this.#logSnapshotTimer !== null) return;
		this.#logSnapshotTimer = setTimeout(() => {
			this.#logSnapshotTimer = null;
			this.#emitSnapshot();
		}, LOG_SNAPSHOT_COALESCE_MS);
	}

	#emitSnapshot(): void {
		if (this.#logSnapshotTimer !== null) {
			clearTimeout(this.#logSnapshotTimer);
			this.#logSnapshotTimer = null;
		}
		this.#snapshotRevision += 1;
		this.#onSnapshotChanged(this.snapshot());
	}
}
