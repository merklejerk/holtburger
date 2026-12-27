import { randomUUID } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import {
	copyFile,
	mkdir,
	readFile,
	realpath,
	rename,
	rm,
	stat,
	writeFile,
} from "node:fs/promises";
import { dirname, join, relative, resolve, sep } from "node:path";
import { z } from "zod";
import {
	PLUGIN_ASSET_MAX_BYTES,
	PLUGIN_ENTRY_MAX_BYTES,
	PLUGIN_ICON_MAX_BYTES,
	pluginIdSchema,
	pluginManifestSchema,
	pluginNetworkDomainSchema,
	pluginOriginSchema,
	type PluginManifest,
	type PluginOrigin,
} from "../../src/app/plugins/plugin-manifest-contract.js";
import { replaceLocalFile } from "../replace-local-file.js";
import { extractSafePluginZip } from "./zip.js";

const persistedPluginRecordSchema = z
	.object({
		id: pluginIdSchema,
		origin: pluginOriginSchema,
		enabledGlobally: z.boolean().default(true),
		enabledByServer: z.record(z.string(), z.boolean()).default({}),
		approvedDomains: z.array(pluginNetworkDomainSchema).default([]),
		forceLoadUnsafe: z.boolean().default(false),
	})
	.strict();
export type PersistedPluginRecord = z.infer<typeof persistedPluginRecordSchema>;

const pluginRegistryDocumentSchema = z.object({
	version: z.literal(1),
	plugins: z.array(persistedPluginRecordSchema).default([]),
});
type PluginRegistryDocument = z.infer<typeof pluginRegistryDocumentSchema>;

export interface LoadedPluginRecord {
	readonly record: PersistedPluginRecord;
	readonly rootDir: string;
	readonly manifest: PluginManifest | null;
	readonly iconDataUrl: string | null;
	readonly customIconDataUrls: Readonly<Record<string, string>>;
	readonly manifestError: string | null;
}

const FORBIDDEN_SVG_PATTERN =
	/<(?:script|foreignObject|iframe|object|embed)\b|\bon[a-z]+\s*=|javascript:|vbscript:|https?:|file:/i;
const ALLOWED_SVG_NAMESPACE_PATTERN =
	/\bxmlns(?::xlink)?\s*=\s*["']http:\/\/www\.w3\.org\/(?:2000\/svg|1999\/xlink)["']/gi;

/**
 * Validates a plugin-bundled monochrome SVG icon and encodes it as a base64 data URL suitable
 * for CSS `mask-image` theme tinting (zero inline HTML injection, zero script execution).
 */
export function validateAndEncodePluginSvgIcon(svgUtf8: string): string {
	const bytes = Buffer.byteLength(svgUtf8, "utf8");
	if (bytes === 0) {
		throw new Error("Plugin SVG icon is empty");
	}
	if (bytes > PLUGIN_ICON_MAX_BYTES) {
		throw new Error(
			`Plugin SVG icon (${bytes} bytes) exceeds limit of ${PLUGIN_ICON_MAX_BYTES} bytes`,
		);
	}
	const trimmed = svgUtf8.trim();
	if (!/<svg\b/i.test(trimmed) || !/<\/svg>\s*$/i.test(trimmed)) {
		throw new Error("Plugin icon must be a valid standalone <svg> document");
	}
	if (!/\bviewBox\s*=/i.test(trimmed)) {
		throw new Error("Plugin SVG icon must declare a viewBox attribute");
	}
	const withoutStandardXmlns = trimmed.replace(
		ALLOWED_SVG_NAMESPACE_PATTERN,
		"",
	);
	if (FORBIDDEN_SVG_PATTERN.test(withoutStandardXmlns)) {
		throw new Error(
			"Plugin SVG icon contains forbidden active content or external URLs",
		);
	}
	return `data:image/svg+xml;base64,${Buffer.from(trimmed, "utf8").toString("base64")}`;
}

/** Verifies `candidate` stays strictly within `rootDir` (including after symlink resolution). */
async function resolvePathWithinRoot(
	rootDir: string,
	relativePath: string,
): Promise<string> {
	if (
		relativePath.length === 0 ||
		relativePath.startsWith("/") ||
		relativePath.includes("\\") ||
		relativePath.includes("\0") ||
		relativePath.split("/").includes("..")
	) {
		throw new Error(`Disallowed relative path '${relativePath}'`);
	}
	const canonicalRoot = await realpath(rootDir);
	const resolvedTarget = resolve(canonicalRoot, relativePath);
	const rel = relative(canonicalRoot, resolvedTarget);
	if (rel.startsWith("..") || rel.includes(`..${sep}`)) {
		throw new Error(`Path '${relativePath}' escapes plugin root`);
	}
	const canonicalTarget = await realpath(resolvedTarget);
	const canonicalRel = relative(canonicalRoot, canonicalTarget);
	if (
		canonicalRel === "" ||
		canonicalRel.startsWith("..") ||
		canonicalRel.includes(`..${sep}`)
	) {
		throw new Error(`Resolved path '${relativePath}' escapes plugin root`);
	}
	return canonicalTarget;
}

/**
 * Atomic registry and package store for installed `.zip`/`.hbplugin` archives and developer-linked
 * local plugin directories.
 */
export class PluginStore {
	readonly #registryPath: string;
	readonly #installedDir: string;
	#document: PluginRegistryDocument = {
		version: 1,
		plugins: [],
	};
	#tail: Promise<void> = Promise.resolve();

	constructor(userDataPluginsDir: string) {
		this.#registryPath = join(userDataPluginsDir, "plugins.json");
		this.#installedDir = join(userDataPluginsDir, "installed");
	}

	get records(): readonly PersistedPluginRecord[] {
		return this.#document.plugins;
	}

	pluginRootDir(record: PersistedPluginRecord): string {
		return record.origin.kind === "installed"
			? join(this.#installedDir, record.id)
			: record.origin.path;
	}

	async load(): Promise<void> {
		let raw: string;
		try {
			raw = await readFile(this.#registryPath, "utf8");
		} catch (error: unknown) {
			if (
				error instanceof Error &&
				"code" in error &&
				error.code === "ENOENT"
			) {
				this.#document = { version: 1, plugins: [] };
				return;
			}
			throw error;
		}
		try {
			this.#document = pluginRegistryDocumentSchema.parse(JSON.parse(raw));
		} catch (error: unknown) {
			const backupPath = `${this.#registryPath}.backup-${randomUUID()}`;
			try {
				await copyFile(
					this.#registryPath,
					backupPath,
					fsConstants.COPYFILE_EXCL,
				);
			} catch (backupError: unknown) {
				console.error(
					"Failed to back up corrupt plugin registry:",
					backupError,
				);
			}
			console.error(
				`Corrupt plugin registry backed up to ${backupPath}; resetting to empty.`,
				error,
			);
			this.#document = { version: 1, plugins: [] };
		}
	}

	#save(): Promise<void> {
		const snapshot = JSON.stringify(this.#document, null, 2);
		this.#tail = this.#tail.then(
			() => replaceLocalFile(this.#registryPath, snapshot),
			() => replaceLocalFile(this.#registryPath, snapshot),
		);
		return this.#tail;
	}

	async readManifestFromDir(rootDir: string): Promise<PluginManifest> {
		const manifestPath = await resolvePathWithinRoot(rootDir, "manifest.json");
		const raw = await readFile(manifestPath, "utf8");
		return pluginManifestSchema.parse(JSON.parse(raw));
	}

	async readIconDataUrlFromDir(
		rootDir: string,
		iconRelPath: string,
	): Promise<string> {
		const iconPath = await resolvePathWithinRoot(rootDir, iconRelPath);
		const info = await stat(iconPath);
		if (!info.isFile()) {
			throw new Error(`Plugin icon '${iconRelPath}' is not a regular file`);
		}
		if (info.size > PLUGIN_ICON_MAX_BYTES) {
			throw new Error(
				`Plugin icon '${iconRelPath}' exceeds maximum size of ${PLUGIN_ICON_MAX_BYTES} bytes`,
			);
		}
		const svgUtf8 = await readFile(iconPath, "utf8");
		return validateAndEncodePluginSvgIcon(svgUtf8);
	}

	async #loadOneRecord(
		record: PersistedPluginRecord,
	): Promise<LoadedPluginRecord> {
		const rootDir = this.pluginRootDir(record);
		try {
			const manifest = await this.readManifestFromDir(rootDir);
			if (manifest.id !== record.id) {
				return {
					record,
					rootDir,
					manifest: null,
					iconDataUrl: null,
					customIconDataUrls: {},
					manifestError: `manifest.json id '${manifest.id}' does not match registered plugin id '${record.id}'`,
				};
			}
			let iconDataUrl: string | null = null;
			if (manifest.icon !== undefined) {
				try {
					iconDataUrl = await this.readIconDataUrlFromDir(
						rootDir,
						manifest.icon,
					);
				} catch (iconError: unknown) {
					console.warn(
						`Ignoring invalid icon for plugin '${record.id}':`,
						iconError instanceof Error ? iconError.message : String(iconError),
					);
				}
			}
			const customIconDataUrls: Record<string, string> = {};
			for (const [iconName, relPath] of Object.entries(manifest.icons)) {
				try {
					customIconDataUrls[iconName] = await this.readIconDataUrlFromDir(
						rootDir,
						relPath,
					);
				} catch (iconError: unknown) {
					console.warn(
						`Ignoring invalid custom icon '${iconName}' for plugin '${record.id}':`,
						iconError instanceof Error ? iconError.message : String(iconError),
					);
				}
			}
			return {
				record,
				rootDir,
				manifest,
				iconDataUrl,
				customIconDataUrls,
				manifestError: null,
			};
		} catch (error: unknown) {
			return {
				record,
				rootDir,
				manifest: null,
				iconDataUrl: null,
				customIconDataUrls: {},
				manifestError: error instanceof Error ? error.message : String(error),
			};
		}
	}

	async loadRecord(pluginId: string): Promise<LoadedPluginRecord | null> {
		const record = this.#document.plugins.find((p) => p.id === pluginId);
		if (record === undefined) return null;
		return this.#loadOneRecord(record);
	}

	async loadAllRecords(): Promise<LoadedPluginRecord[]> {
		const loaded: LoadedPluginRecord[] = [];
		for (const record of this.#document.plugins) {
			loaded.push(await this.#loadOneRecord(record));
		}
		return loaded;
	}

	async readEntrySource(
		record: PersistedPluginRecord,
		manifest: PluginManifest,
	): Promise<string> {
		const rootDir = this.pluginRootDir(record);
		const entryPath = await resolvePathWithinRoot(rootDir, manifest.entry);
		const info = await stat(entryPath);
		if (info.size > PLUGIN_ENTRY_MAX_BYTES) {
			throw new Error(
				`Plugin entry '${manifest.entry}' exceeds maximum size of ${PLUGIN_ENTRY_MAX_BYTES} bytes`,
			);
		}
		return readFile(entryPath, "utf8");
	}

	/** Loads a read-only UTF-8 asset from `<pluginRoot>/data/<filename>` without path traversal. */
	async readAssetText(
		record: PersistedPluginRecord,
		filename: string,
	): Promise<string> {
		const trimmed = filename.trim();
		if (
			trimmed.length === 0 ||
			trimmed.includes("/") ||
			trimmed.includes("\\") ||
			trimmed === "." ||
			trimmed === ".."
		) {
			throw new Error(`Invalid plugin asset filename '${filename}'`);
		}
		const rootDir = this.pluginRootDir(record);
		const assetPath = await resolvePathWithinRoot(rootDir, `data/${trimmed}`);
		const info = await stat(assetPath);
		if (info.size > PLUGIN_ASSET_MAX_BYTES) {
			throw new Error(
				`Plugin asset '${trimmed}' exceeds maximum size of ${PLUGIN_ASSET_MAX_BYTES} bytes`,
			);
		}
		return readFile(assetPath, "utf8");
	}

	/** Installs a plugin from a `.zip` / `.hbplugin` buffer into the managed installed directory. */
	async installFromZipBuffer(zipBytes: Uint8Array): Promise<{
		readonly record: PersistedPluginRecord;
		readonly manifest: PluginManifest;
	}> {
		const entries = extractSafePluginZip(zipBytes);
		const manifestEntry = entries.find(
			(entry) => entry.path === "manifest.json",
		);
		if (manifestEntry === undefined) {
			throw new Error("Plugin bundle is missing manifest.json");
		}
		const manifest = pluginManifestSchema.parse(
			JSON.parse(Buffer.from(manifestEntry.data).toString("utf8")),
		);
		const normalizedEntry = manifest.entry.replace(/^(?:\.\/)+/, "");
		if (!entries.some((entry) => entry.path === normalizedEntry)) {
			throw new Error(
				`Plugin bundle is missing entrypoint '${manifest.entry}'`,
			);
		}

		const targetDir = join(this.#installedDir, manifest.id);
		const swapId = randomUUID();
		const stagingDir = join(
			this.#installedDir,
			`.staging-${manifest.id}-${swapId}`,
		);
		const backupDir = join(
			this.#installedDir,
			`.backup-${manifest.id}-${swapId}`,
		);
		await mkdir(stagingDir, { recursive: true });
		let movedExistingToBackup = false;
		try {
			for (const entry of entries) {
				const dest = join(stagingDir, entry.path);
				await mkdir(dirname(dest), { recursive: true });
				await writeFile(dest, entry.data);
			}
			await mkdir(this.#installedDir, { recursive: true });
			try {
				await rename(targetDir, backupDir);
				movedExistingToBackup = true;
			} catch (renameErr: unknown) {
				if (!(
					renameErr instanceof Error &&
					"code" in renameErr &&
					renameErr.code === "ENOENT"
				)) {
					throw renameErr;
				}
			}
			await rename(stagingDir, targetDir);
			if (movedExistingToBackup) {
				await rm(backupDir, { recursive: true, force: true });
			}
		} catch (error) {
			await rm(stagingDir, { recursive: true, force: true });
			if (movedExistingToBackup) {
				await rename(backupDir, targetDir).catch(() => {});
			}
			throw error;
		}

		const nextRecord = this.#buildPersistedRecord(manifest, {
			kind: "installed",
		});
		this.#upsertRecord(nextRecord);
		await this.#save();
		return { record: nextRecord, manifest };
	}

	/** Links a live developer plugin folder without copying files (enables `fs.watch` hot reload). */
	async linkDevFolder(folderPath: string): Promise<{
		readonly record: PersistedPluginRecord;
		readonly manifest: PluginManifest;
	}> {
		const canonicalPath = await realpath(folderPath);
		const manifest = await this.readManifestFromDir(canonicalPath);
		await resolvePathWithinRoot(canonicalPath, manifest.entry);

		const nextRecord = this.#buildPersistedRecord(manifest, {
			kind: "dev-folder",
			path: canonicalPath,
		});
		this.#upsertRecord(nextRecord);
		await this.#save();
		return { record: nextRecord, manifest };
	}

	async uninstall(pluginId: string): Promise<void> {
		const safeId = pluginIdSchema.parse(pluginId);
		const existing = this.#document.plugins.find((p) => p.id === safeId);
		if (existing === undefined) return;
		this.#document = {
			...this.#document,
			plugins: this.#document.plugins.filter((p) => p.id !== safeId),
		};
		if (existing.origin.kind === "installed") {
			await rm(join(this.#installedDir, safeId), {
				recursive: true,
				force: true,
			});
		}
		await this.#save();
	}

	async setEnabled(
		pluginId: string,
		enabled: boolean,
		scope: "global" | "server",
		serverScope: string | null,
	): Promise<void> {
		await this.#mutateRecord(pluginId, (existing) => {
			if (scope === "global") {
				return { ...existing, enabledGlobally: enabled };
			}
			if (serverScope === null) {
				throw new Error("Server scope is required for per-server enablement");
			}
			return {
				...existing,
				enabledByServer: {
					...existing.enabledByServer,
					[serverScope]: enabled,
				},
			};
		});
	}

	async approveDomains(
		pluginId: string,
		domains: readonly string[],
	): Promise<void> {
		await this.#mutateRecord(pluginId, (existing) => {
			const normalized = Array.from(
				new Set([
					...existing.approvedDomains,
					...domains.map((d) => pluginNetworkDomainSchema.parse(d)),
				]),
			).sort();
			return { ...existing, approvedDomains: normalized };
		});
	}

	async setForceLoadUnsafe(
		pluginId: string,
		forceLoadUnsafe: boolean,
	): Promise<void> {
		await this.#mutateRecord(pluginId, (existing) => ({
			...existing,
			forceLoadUnsafe,
		}));
	}

	#buildPersistedRecord(
		manifest: PluginManifest,
		origin: PluginOrigin,
	): PersistedPluginRecord {
		const existing = this.#document.plugins.find((p) => p.id === manifest.id);
		const approvedDomains = existing
			? existing.approvedDomains.filter((d) => manifest.network.includes(d))
			: [];
		return {
			id: manifest.id,
			origin,
			enabledGlobally: existing?.enabledGlobally ?? true,
			enabledByServer: existing?.enabledByServer ?? {},
			approvedDomains,
			forceLoadUnsafe: existing?.forceLoadUnsafe ?? false,
		};
	}

	async #mutateRecord(
		pluginId: string,
		updater: (existing: PersistedPluginRecord) => PersistedPluginRecord,
	): Promise<void> {
		const safeId = pluginIdSchema.parse(pluginId);
		const existing = this.#document.plugins.find((p) => p.id === safeId);
		if (existing === undefined) {
			throw new Error(`Unknown plugin '${safeId}'`);
		}
		this.#upsertRecord(updater(existing));
		await this.#save();
	}

	#upsertRecord(next: PersistedPluginRecord): void {
		const plugins = this.#document.plugins.filter((p) => p.id !== next.id);
		plugins.push(next);
		plugins.sort((a, b) => a.id.localeCompare(b.id));
		this.#document = { ...this.#document, plugins };
	}
}

/** Resolves whether a plugin is enabled for the active server (per-server override beats global). */
export function isPluginEffectivelyEnabled(
	record: Pick<PersistedPluginRecord, "enabledGlobally" | "enabledByServer">,
	serverScope: string | null,
): boolean {
	if (
		serverScope !== null &&
		Object.prototype.hasOwnProperty.call(record.enabledByServer, serverScope)
	) {
		return record.enabledByServer[serverScope];
	}
	return record.enabledGlobally;
}
