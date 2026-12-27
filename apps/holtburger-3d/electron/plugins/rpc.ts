import {
	pluginStorageKeySchema,
	pluginStorageScopeSchema,
	type WorkerToMainMessage,
} from "../../src/app/plugins/plugin-ipc-contract.js";
import {
	executeProxiedPluginHttp,
	type PluginFetchImpl,
} from "./http-proxy.js";
import type {
	PluginStorageScopeContext,
	PluginStorageStore,
} from "./storage-store.js";
import type { PersistedPluginRecord, PluginStore } from "./store.js";

const MAX_PLUGIN_RPC_JSON_BYTES = 1024 * 1024;
const MAX_PLUGIN_DEV_STATE_VALUE_BYTES = 4 * 1024 * 1024;
const MAX_PLUGIN_JSON_DEPTH = 32;

function invalidRequestError(message: string): Error & { code: string } {
	const error = new Error(message) as Error & { code: string };
	error.code = "invalid_request";
	return error;
}

/**
 * Strictly validates that an untrusted value from a plugin Worker is plain JSON-compatible data
 * (no `NaN`/`Infinity`, `BigInt`, `Map`/`Set`/`Uint8Array`, functions, circular references, or
 * excessive nesting/size) before it can be MessagePack-encoded toward the Rust sidecar or stored.
 */
function sanitizePluginJsonValue(
	raw: unknown,
	label: string,
	maxBytes: number = MAX_PLUGIN_RPC_JSON_BYTES,
): unknown {
	const seen = new WeakSet<object>();
	const walk = (value: unknown, depth: number): unknown => {
		if (depth > MAX_PLUGIN_JSON_DEPTH) {
			throw invalidRequestError(
				`${label} exceeds maximum nesting depth of ${MAX_PLUGIN_JSON_DEPTH}`,
			);
		}
		if (
			value === null ||
			typeof value === "boolean" ||
			typeof value === "string"
		) {
			return value;
		}
		if (typeof value === "number") {
			if (!Number.isFinite(value)) {
				throw invalidRequestError(
					`${label} must not contain non-finite numbers (NaN/Infinity)`,
				);
			}
			return value;
		}
		if (typeof value !== "object") {
			throw invalidRequestError(
				`${label} contains unsupported value type '${typeof value}'`,
			);
		}
		if (seen.has(value)) {
			throw invalidRequestError(`${label} contains circular references`);
		}
		seen.add(value);
		try {
			if (Array.isArray(value)) {
				return value.map((item) =>
					item === undefined ? null : walk(item, depth + 1),
				);
			}
			const proto = Object.getPrototypeOf(value) as object | null;
			if (proto !== Object.prototype && proto !== null) {
				throw invalidRequestError(
					`${label} must contain only plain JSON objects and arrays`,
				);
			}
			const out: Record<string, unknown> = {};
			for (const [k, v] of Object.entries(value)) {
				if (v === undefined) continue;
				out[k] = walk(v, depth + 1);
			}
			return out;
		} finally {
			seen.delete(value);
		}
	};

	const normalized = walk(raw, 0);
	const serialized = JSON.stringify(normalized);
	if (serialized === undefined) {
		throw invalidRequestError(`${label} is required`);
	}
	const bytes = Buffer.byteLength(serialized, "utf8");
	if (bytes > maxBytes) {
		throw invalidRequestError(
			`${label} (${bytes} bytes) exceeds limit of ${maxBytes} bytes`,
		);
	}
	return normalized;
}

/** Narrow Live API bridge over the internal sidecar pipe (no localhost HTTP/WS required). */
export interface PluginLiveApiBridge {
	query(query: unknown): Promise<unknown>;
	preview(request: unknown): Promise<unknown>;
	command(command: unknown, wait?: unknown): Promise<unknown>;
	pollEvents(
		since: number,
		topics?: readonly string[],
		limit?: number,
	): Promise<unknown>;
	setEventStreamEnabled(enabled: boolean): Promise<void>;
}

export type PluginRpcMethod = Extract<
	WorkerToMainMessage,
	{ kind: "rpc" }
>["method"];

export interface PluginRpcExecutionContext {
	readonly record: PersistedPluginRecord;
	readonly store: PluginStore;
	readonly storage: PluginStorageStore;
	readonly storageContext: PluginStorageScopeContext;
	readonly devStateByPlugin: Map<string, Map<string, unknown>>;
	readonly fetchImpl: PluginFetchImpl | undefined;
	readonly requireLiveApi: () => PluginLiveApiBridge;
	readonly onStorageBytesChanged: (totalBytes: number) => void;
}

/** Executes one validated plugin Worker RPC call against Main-owned host services. */
export async function executePluginWorkerRpc(
	ctx: PluginRpcExecutionContext,
	method: PluginRpcMethod,
	params: unknown,
): Promise<unknown> {
	const p = (params ?? {}) as Record<string, unknown>;
	const pluginId = ctx.record.id;

	switch (method) {
		case "live-api.query": {
			const liveApi = ctx.requireLiveApi();
			const query = sanitizePluginJsonValue(p.query, "Live API query");
			return liveApi.query(query);
		}
		case "live-api.preview": {
			const liveApi = ctx.requireLiveApi();
			const request = sanitizePluginJsonValue(p.request, "Live API preview");
			return liveApi.preview(request);
		}
		case "live-api.command": {
			const liveApi = ctx.requireLiveApi();
			const command = sanitizePluginJsonValue(p.command, "Live API command");
			const wait =
				p.wait === undefined
					? undefined
					: sanitizePluginJsonValue(p.wait, "Live API wait policy");
			return liveApi.command(command, wait);
		}
		case "live-api.poll-events": {
			const liveApi = ctx.requireLiveApi();
			let since = 0;
			if (p.since !== undefined) {
				if (
					typeof p.since !== "number" ||
					!Number.isSafeInteger(p.since) ||
					p.since < 0
				) {
					throw invalidRequestError(
						"pollEvents 'since' must be a non-negative integer",
					);
				}
				since = p.since;
			}
			let topics: string[] | undefined;
			if (p.topics !== undefined) {
				if (
					!Array.isArray(p.topics) ||
					p.topics.some((t) => typeof t !== "string")
				) {
					throw invalidRequestError(
						"pollEvents 'topics' must be an array of topic strings",
					);
				}
				topics = p.topics as string[];
			}
			let limit: number | undefined;
			if (p.limit !== undefined) {
				if (
					typeof p.limit !== "number" ||
					!Number.isSafeInteger(p.limit) ||
					p.limit < 1 ||
					p.limit > 500
				) {
					throw invalidRequestError(
						"pollEvents 'limit' must be an integer between 1 and 500",
					);
				}
				limit = p.limit;
			}
			return liveApi.pollEvents(since, topics, limit);
		}
		case "storage.get": {
			const scope = pluginStorageScopeSchema.parse(p.scope);
			return ctx.storage.get(
				pluginId,
				scope,
				String(p.key ?? ""),
				ctx.storageContext,
			);
		}
		case "storage.set": {
			const scope = pluginStorageScopeSchema.parse(p.scope);
			const cleanValue = sanitizePluginJsonValue(
				p.value,
				"storage value",
				MAX_PLUGIN_DEV_STATE_VALUE_BYTES,
			);
			const res = await ctx.storage.set(
				pluginId,
				scope,
				String(p.key ?? ""),
				cleanValue,
				ctx.storageContext,
			);
			ctx.onStorageBytesChanged(res.totalBytes);
			return true;
		}
		case "storage.delete": {
			const scope = pluginStorageScopeSchema.parse(p.scope);
			const res = await ctx.storage.delete(
				pluginId,
				scope,
				String(p.key ?? ""),
				ctx.storageContext,
			);
			ctx.onStorageBytesChanged(res.totalBytes);
			return true;
		}
		case "storage.keys": {
			const scope = pluginStorageScopeSchema.parse(p.scope);
			return ctx.storage.keys(pluginId, scope, ctx.storageContext);
		}
		case "asset.load": {
			const filename = typeof p.filename === "string" ? p.filename : "";
			return ctx.store.readAssetText(ctx.record, filename);
		}
		case "http.request": {
			return executeProxiedPluginHttp(params, ctx.record.approvedDomains, {
				fetchImpl: ctx.fetchImpl,
			});
		}
		case "dev-state.get": {
			const key = pluginStorageKeySchema.parse(p.key);
			return ctx.devStateByPlugin.get(pluginId)?.get(key) ?? null;
		}
		case "dev-state.set": {
			const key = pluginStorageKeySchema.parse(p.key);
			let bag = ctx.devStateByPlugin.get(pluginId);
			if (bag === undefined) {
				bag = new Map();
				ctx.devStateByPlugin.set(pluginId, bag);
			}
			if (p.value === undefined) {
				bag.delete(key);
			} else {
				const cleanValue = sanitizePluginJsonValue(
					p.value,
					"devState value",
					MAX_PLUGIN_DEV_STATE_VALUE_BYTES,
				);
				bag.set(key, cleanValue);
			}
			return true;
		}
	}
}
