import { createHash } from "node:crypto";
import { mkdir, readdir, readFile, rm, stat } from "node:fs/promises";
import { join } from "node:path";
import {
	PLUGIN_STORAGE_MAX_BYTES,
	pluginIdSchema,
} from "../../src/app/plugins/plugin-manifest-contract.js";
import {
	pluginStorageKeySchema,
	type PluginStorageScope,
} from "../../src/app/plugins/plugin-ipc-contract.js";
import { replaceLocalFile } from "../replace-local-file.js";

/** Context describing the active server/character scopes for one plugin storage operation. */
export interface PluginStorageScopeContext {
	readonly serverScope: string | null;
	readonly characterKey: string | null;
}

function hashScopeSegment(value: string): string {
	return createHash("sha256").update(value, "utf8").digest("hex").slice(0, 24);
}

/**
 * Computes total on-disk bytes under a directory tree without following symlinks.
 */
async function directoryByteSize(rootDir: string): Promise<number> {
	let entries;
	try {
		entries = await readdir(rootDir, { withFileTypes: true });
	} catch (error: unknown) {
		if (error instanceof Error && "code" in error && error.code === "ENOENT") {
			return 0;
		}
		throw error;
	}
	let total = 0;
	for (const entry of entries) {
		if (entry.isSymbolicLink()) continue;
		const fullPath = join(rootDir, entry.name);
		if (entry.isDirectory()) {
			total += await directoryByteSize(fullPath);
		} else if (entry.isFile()) {
			const info = await stat(fullPath).catch(() => null);
			if (info !== null) total += info.size;
		}
	}
	return total;
}

/**
 * Sandboxed, quota-enforced JSON key-value store for plugins across `global`, `server`,
 * and `character` scopes. Never exposes raw host paths to plugin code.
 */
export class PluginStorageStore {
	readonly #rootDir: string;
	readonly #maxBytesPerPlugin: number;
	readonly #tails = new Map<string, Promise<unknown>>();

	constructor(
		rootDir: string,
		maxBytesPerPlugin: number = PLUGIN_STORAGE_MAX_BYTES,
	) {
		this.#rootDir = rootDir;
		this.#maxBytesPerPlugin = maxBytesPerPlugin;
	}

	#enqueue<T>(pluginId: string, operation: () => Promise<T>): Promise<T> {
		const previous = this.#tails.get(pluginId) ?? Promise.resolve();
		const next = previous.then(operation, operation);
		this.#tails.set(
			pluginId,
			next.catch(() => undefined),
		);
		return next;
	}

	#pluginRoot(pluginId: string): string {
		const safeId = pluginIdSchema.parse(pluginId);
		return join(this.#rootDir, safeId);
	}

	#scopeFilePath(
		pluginId: string,
		scope: PluginStorageScope,
		context: PluginStorageScopeContext,
	): string {
		const pluginDir = this.#pluginRoot(pluginId);
		switch (scope) {
			case "global":
				return join(pluginDir, "global.json");
			case "server": {
				if (context.serverScope === null) {
					throw new Error("Server storage scope requires an active server");
				}
				return join(
					pluginDir,
					"servers",
					`${hashScopeSegment(context.serverScope)}.json`,
				);
			}
			case "character": {
				if (context.characterKey === null) {
					throw new Error(
						"Character storage scope requires an active character",
					);
				}
				return join(
					pluginDir,
					"characters",
					`${hashScopeSegment(context.characterKey)}.json`,
				);
			}
		}
	}

	async #readScopeMap(filePath: string): Promise<Record<string, unknown>> {
		let raw: string;
		try {
			raw = await readFile(filePath, "utf8");
		} catch (error: unknown) {
			if (
				error instanceof Error &&
				"code" in error &&
				error.code === "ENOENT"
			) {
				return {};
			}
			throw error;
		}
		const parsed: unknown = JSON.parse(raw);
		if (
			typeof parsed !== "object" ||
			parsed === null ||
			Array.isArray(parsed)
		) {
			return {};
		}
		return parsed as Record<string, unknown>;
	}

	async get(
		pluginId: string,
		scope: PluginStorageScope,
		key: string,
		context: PluginStorageScopeContext,
	): Promise<unknown> {
		const safeKey = pluginStorageKeySchema.parse(key);
		return this.#enqueue(pluginId, async () => {
			const filePath = this.#scopeFilePath(pluginId, scope, context);
			const map = await this.#readScopeMap(filePath);
			return Object.prototype.hasOwnProperty.call(map, safeKey)
				? map[safeKey]
				: null;
		});
	}

	async keys(
		pluginId: string,
		scope: PluginStorageScope,
		context: PluginStorageScopeContext,
	): Promise<string[]> {
		return this.#enqueue(pluginId, async () => {
			const filePath = this.#scopeFilePath(pluginId, scope, context);
			const map = await this.#readScopeMap(filePath);
			return Object.keys(map).sort();
		});
	}

	async set(
		pluginId: string,
		scope: PluginStorageScope,
		key: string,
		value: unknown,
		context: PluginStorageScopeContext,
	): Promise<{ readonly totalBytes: number }> {
		const safeKey = pluginStorageKeySchema.parse(key);
		return this.#enqueue(pluginId, async () => {
			const pluginDir = this.#pluginRoot(pluginId);
			const filePath = this.#scopeFilePath(pluginId, scope, context);
			const map = await this.#readScopeMap(filePath);
			const previousFileSize =
				(await stat(filePath).catch(() => null))?.size ?? 0;
			const currentTotal = await directoryByteSize(pluginDir);

			map[safeKey] = value;
			const encoded = JSON.stringify(map);
			const nextFileSize = Buffer.byteLength(encoded, "utf8");
			const projectedTotal =
				Math.max(0, currentTotal - previousFileSize) + nextFileSize;
			if (projectedTotal > this.#maxBytesPerPlugin) {
				throw new Error(
					`Plugin storage quota exceeded (${projectedTotal} bytes > ${this.#maxBytesPerPlugin} bytes)`,
				);
			}

			await replaceLocalFile(filePath, encoded);
			return { totalBytes: projectedTotal };
		});
	}

	async delete(
		pluginId: string,
		scope: PluginStorageScope,
		key: string,
		context: PluginStorageScopeContext,
	): Promise<{ readonly totalBytes: number }> {
		const safeKey = pluginStorageKeySchema.parse(key);
		return this.#enqueue(pluginId, async () => {
			const pluginDir = this.#pluginRoot(pluginId);
			const filePath = this.#scopeFilePath(pluginId, scope, context);
			const map = await this.#readScopeMap(filePath);
			if (Object.prototype.hasOwnProperty.call(map, safeKey)) {
				delete map[safeKey];
				if (Object.keys(map).length === 0) {
					await rm(filePath, { force: true });
				} else {
					await replaceLocalFile(filePath, JSON.stringify(map));
				}
			}
			const totalBytes = await directoryByteSize(pluginDir);
			return { totalBytes };
		});
	}

	async usageBytes(pluginId: string): Promise<number> {
		return this.#enqueue(pluginId, async () =>
			directoryByteSize(this.#pluginRoot(pluginId)),
		);
	}

	async removeAllForPlugin(pluginId: string): Promise<void> {
		try {
			await this.#enqueue(pluginId, async () => {
				await rm(this.#pluginRoot(pluginId), { recursive: true, force: true });
			});
		} finally {
			this.#tails.delete(pluginId);
		}
	}

	async ensureRoot(): Promise<void> {
		await mkdir(this.#rootDir, { recursive: true });
	}
}
