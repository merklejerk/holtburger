import { mkdir, readdir, readFile, rename, rm, stat } from "node:fs/promises";
import { randomUUID } from "node:crypto";
import { join, resolve } from "node:path";
import { z } from "zod";
import { replaceLocalFile } from "./replace-local-file.js";
import type { OverlayCacheStats } from "../src/app/desktop/asset-overlay-contract.js";

const SHA256_RE = /^[0-9a-f]{64}$/;

const overlayStoreStateSchema = z
	.object({
		version: z.literal(1),
		/** Ordered pack sha256 lists (lowest-to-highest precedence) keyed by server endpoint scope. */
		pinnedPacksByServer: z.record(
			z.string().min(1),
			z.array(z.string().regex(SHA256_RE)),
		),
	})
	.strict();

type OverlayStoreState = z.infer<typeof overlayStoreStateSchema>;

function normalizeSha256(value: string): string {
	const normalized = value.trim().toLowerCase();
	if (!SHA256_RE.test(normalized)) {
		throw new Error(`Invalid overlay pack sha256: ${value}`);
	}
	return normalized;
}

/**
 * Content-addressed local cache for converted server overlay `.hba` packs.
 *
 * Layout:
 * - `<root>/state.json` — server-to-pack pins
 * - `<root>/packs/<sha256>.hba` — immutable per-pack HBA archives
 * - `<root>/tmp/` — transient download and conversion staging
 */
export class AssetOverlayStore {
	readonly #root: string;
	readonly #statePath: string;
	readonly #packsDir: string;
	readonly #tmpDir: string;
	#state: OverlayStoreState = { version: 1, pinnedPacksByServer: {} };
	#loaded = false;
	#tail: Promise<void> = Promise.resolve();

	constructor(root: string) {
		this.#root = resolve(root);
		this.#statePath = join(this.#root, "state.json");
		this.#packsDir = join(this.#root, "packs");
		this.#tmpDir = join(this.#root, "tmp");
	}

	/** Loads persisted pin state and removes any orphaned temp files from prior runs. */
	async load(): Promise<void> {
		await this.#serialize(async () => {
			await this.#loadUnlocked();
			await rm(this.#tmpDir, { recursive: true, force: true });
		});
	}

	/** Absolute path for a cached pack archive by SHA-256 digest. */
	packPath(sha256: string): string {
		return join(this.#packsDir, `${normalizeSha256(sha256)}.hba`);
	}

	/** Returns true when the converted `.hba` for `sha256` is already present on disk. */
	async hasPack(sha256: string): Promise<boolean> {
		try {
			const info = await stat(this.packPath(sha256));
			return info.isFile() && info.size > 0;
		} catch {
			return false;
		}
	}

	/** Allocates a unique staging path under `<root>/tmp/` and ensures the directory exists. */
	async createTempPath(extension: string): Promise<string> {
		await mkdir(this.#tmpDir, { recursive: true });
		return join(this.#tmpDir, `${randomUUID()}${extension}`);
	}

	/** Atomically publishes a converted `.hba` file into `<root>/packs/<sha256>.hba`. */
	async commitPack(sha256: string, stagedHbaPath: string): Promise<string> {
		const target = this.packPath(sha256);
		await mkdir(this.#packsDir, { recursive: true });
		await rename(stagedHbaPath, target);
		return target;
	}

	/**
	 * Returns the previously pinned overlay `.hba` paths (highest-precedence first) for
	 * `serverScope` if and only if at least one pack is pinned and every file exists on disk.
	 */
	async resolveCachedOverlays(serverScope: string): Promise<string[] | null> {
		await this.#ensureLoaded();
		const pinned = this.#state.pinnedPacksByServer[serverScope];
		if (pinned === undefined || pinned.length === 0) return null;
		const paths: string[] = [];
		const seen = new Set<string>();
		// Stored lowest-to-highest (manifest order); return highest-precedence-first for --overlay.
		for (let index = pinned.length - 1; index >= 0; index -= 1) {
			const sha = pinned[index];
			if (seen.has(sha)) continue;
			seen.add(sha);
			if (!(await this.hasPack(sha))) return null;
			paths.push(this.packPath(sha));
		}
		return paths;
	}

	/** Records the active pack list for `serverScope` and garbage-collects unreferenced packs. */
	async setPinnedPacks(
		serverScope: string,
		manifestOrderedSha256s: readonly string[],
		protectedPaths: ReadonlySet<string> = new Set(),
	): Promise<void> {
		const normalized = manifestOrderedSha256s.map(normalizeSha256);
		await this.#serialize(async () => {
			await this.#loadUnlocked();
			const nextPins = { ...this.#state.pinnedPacksByServer };
			if (normalized.length === 0) {
				delete nextPins[serverScope];
			} else {
				nextPins[serverScope] = normalized;
			}
			await this.#saveUnlocked({ version: 1, pinnedPacksByServer: nextPins });
			await this.#gcUnlocked(protectedPaths);
		});
	}

	/** Removes a deleted server's pinned packs and garbage-collects unreferenced `.hba` files. */
	async removeServer(
		serverScope: string,
		protectedPaths: ReadonlySet<string> = new Set(),
	): Promise<void> {
		await this.#serialize(async () => {
			await this.#loadUnlocked();
			if (!(serverScope in this.#state.pinnedPacksByServer)) return;
			const nextPins = { ...this.#state.pinnedPacksByServer };
			delete nextPins[serverScope];
			await this.#saveUnlocked({ version: 1, pinnedPacksByServer: nextPins });
			await this.#gcUnlocked(protectedPaths);
		});
	}

	/** Reports the number and total disk size of cached `.hba` packs pinned by one server. */
	async serverStats(serverScope: string): Promise<OverlayCacheStats> {
		await this.#ensureLoaded();
		const pinned = this.#state.pinnedPacksByServer[serverScope];
		if (pinned === undefined || pinned.length === 0) {
			return { packCount: 0, totalBytes: 0 };
		}
		let packCount = 0;
		let totalBytes = 0;
		for (const sha of new Set(pinned)) {
			try {
				const info = await stat(this.packPath(sha));
				if (info.isFile()) {
					packCount += 1;
					totalBytes += info.size;
				}
			} catch (error) {
				if (!isNotFound(error)) throw error;
			}
		}
		return { packCount, totalBytes };
	}

	/** Reports the number and total disk size of cached `.hba` packs. */
	async stats(): Promise<OverlayCacheStats> {
		let entries: string[];
		try {
			entries = await readdir(this.#packsDir);
		} catch (error) {
			if (isNotFound(error)) return { packCount: 0, totalBytes: 0 };
			throw error;
		}
		let packCount = 0;
		let totalBytes = 0;
		for (const name of entries) {
			if (!name.endsWith(".hba")) continue;
			try {
				const info = await stat(join(this.#packsDir, name));
				if (info.isFile()) {
					packCount += 1;
					totalBytes += info.size;
				}
			} catch (error) {
				if (!isNotFound(error)) throw error;
			}
		}
		return { packCount, totalBytes };
	}

	/** Deletes all cached `.hba` packs not actively mounted and clears their server pins. */
	async clearPacks(
		protectedPaths: ReadonlySet<string> = new Set(),
	): Promise<OverlayCacheStats> {
		await this.#serialize(async () => {
			await this.#loadUnlocked();
			const protectedSet = new Set(
				[...protectedPaths].map((value) => resolve(value)),
			);
			const remainingHashes = new Set<string>();
			let entries: string[] = [];
			try {
				entries = await readdir(this.#packsDir);
			} catch (error) {
				if (!isNotFound(error)) throw error;
			}
			for (const name of entries) {
				const fullPath = resolve(join(this.#packsDir, name));
				if (protectedSet.has(fullPath)) {
					if (name.endsWith(".hba")) {
						remainingHashes.add(name.slice(0, -".hba".length));
					}
					continue;
				}
				await rm(fullPath, { force: true });
			}
			const nextPins: Record<string, string[]> = {};
			for (const [scope, hashes] of Object.entries(
				this.#state.pinnedPacksByServer,
			)) {
				if (hashes.every((sha) => remainingHashes.has(sha))) {
					nextPins[scope] = hashes;
				}
			}
			await this.#saveUnlocked({ version: 1, pinnedPacksByServer: nextPins });
		});
		return this.stats();
	}

	async #ensureLoaded(): Promise<void> {
		if (this.#loaded) return;
		await this.#serialize(() => this.#loadUnlocked());
	}

	async #loadUnlocked(): Promise<void> {
		if (this.#loaded) return;
		try {
			const raw = await readFile(this.#statePath, "utf8");
			const parsed = overlayStoreStateSchema.safeParse(JSON.parse(raw));
			this.#state = parsed.success
				? parsed.data
				: { version: 1, pinnedPacksByServer: {} };
		} catch (error) {
			if (!isNotFound(error) && !(error instanceof SyntaxError)) throw error;
			this.#state = { version: 1, pinnedPacksByServer: {} };
		}
		this.#loaded = true;
	}

	async #saveUnlocked(next: OverlayStoreState): Promise<void> {
		await mkdir(this.#root, { recursive: true });
		await replaceLocalFile(
			this.#statePath,
			`${JSON.stringify(next, null, 2)}\n`,
		);
		this.#state = next;
	}

	async #gcUnlocked(protectedPaths: ReadonlySet<string>): Promise<void> {
		const referenced = new Set<string>();
		for (const hashes of Object.values(this.#state.pinnedPacksByServer)) {
			for (const sha of hashes) referenced.add(sha);
		}
		const protectedSet = new Set(
			[...protectedPaths].map((value) => resolve(value)),
		);
		let entries: string[];
		try {
			entries = await readdir(this.#packsDir);
		} catch (error) {
			if (isNotFound(error)) return;
			throw error;
		}
		for (const name of entries) {
			if (!name.endsWith(".hba")) continue;
			const sha = name.slice(0, -".hba".length);
			const fullPath = resolve(join(this.#packsDir, name));
			if (!referenced.has(sha) && !protectedSet.has(fullPath)) {
				await rm(fullPath, { force: true });
			}
		}
	}

	#serialize<T>(operation: () => Promise<T>): Promise<T> {
		const run = this.#tail.then(operation);
		this.#tail = run.then(
			() => undefined,
			() => undefined,
		);
		return run;
	}
}

function isNotFound(error: unknown): boolean {
	return (
		error instanceof Error &&
		"code" in error &&
		(error as { code?: unknown }).code === "ENOENT"
	);
}
