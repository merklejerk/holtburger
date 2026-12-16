import { z } from "zod";

/** Supported AC Asset Overlay specification schema version. */
export const OVERLAY_SCHEMA_VERSION = 1;
/** Maximum allowed manifest.json payload size in bytes. */
export const MAX_MANIFEST_BYTES = 1024 * 1024;
/** Maximum number of packs permitted in one manifest. */
const MAX_PACKS_PER_MANIFEST = 256;
/** Maximum compressed .zip size per pack in bytes. */
export const MAX_PACK_COMPRESSED_BYTES = 512 * 1024 * 1024;
/** Maximum cumulative compressed bytes across all packs in one manifest. */
export const MAX_TOTAL_MANIFEST_COMPRESSED_BYTES = 2 * 1024 * 1024 * 1024;
/** Maximum cumulative decompressed bytes permitted per pack. */
export const MAX_PACK_UNCOMPRESSED_BYTES = 1024 * 1024 * 1024;
/** Maximum decompressed bytes permitted for a single DAT record entry. */
export const MAX_ENTRY_UNCOMPRESSED_BYTES = 64 * 1024 * 1024;
/** Maximum number of resource entries permitted in a single pack. */
export const MAX_ENTRIES_PER_PACK = 100_000;
/** Maximum HTTP redirect hops followed for manifest or pack fetches. */
export const MAX_HTTP_REDIRECTS = 5;

const HTTP_URL_MESSAGE = "Manifest URL must use http:// or https://";

/** Validates an http:// or https:// URL string. */
function isHttpOrHttpsUrl(value: string): boolean {
	try {
		const parsed = new URL(value);
		return parsed.protocol === "http:" || parsed.protocol === "https:";
	} catch {
		return false;
	}
}

/** Per-server overlay discovery policy stored in launcher settings. */
export const serverAssetOverlaySchema = z.discriminatedUnion("mode", [
	z.object({ mode: z.literal("auto") }).strict(),
	z
		.object({
			mode: z.literal("custom"),
			manifestUrl: z
				.string()
				.trim()
				.min(1)
				.refine(isHttpOrHttpsUrl, HTTP_URL_MESSAGE),
		})
		.strict(),
	z.object({ mode: z.literal("disabled") }).strict(),
]);

export type ServerAssetOverlay = z.infer<typeof serverAssetOverlaySchema>;

/** Default policy for new and migrated servers. */
export const DEFAULT_SERVER_ASSET_OVERLAY: ServerAssetOverlay = {
	mode: "auto",
};

/** One pack reference inside an AC Asset Overlay v1 manifest.json. */
const overlayPackEntrySchema = z
	.object({
		url: z.string().trim().min(1),
		sha256: z
			.string()
			.trim()
			.regex(/^[0-9a-fA-F]{64}$/, "Expected 64-character hexadecimal sha256"),
		bytes: z.number().int().nonnegative().max(MAX_PACK_COMPRESSED_BYTES),
	})
	.passthrough();

/** Top-level AC Asset Overlay v1 manifest; unknown optional extension properties are permitted. */
export const overlayManifestSchema = z
	.object({
		schema: z.literal(OVERLAY_SCHEMA_VERSION),
		packs: z.array(overlayPackEntrySchema).max(MAX_PACKS_PER_MANIFEST),
	})
	.passthrough()
	.superRefine((manifest, context) => {
		let totalBytes = 0;
		for (const pack of manifest.packs) {
			totalBytes += pack.bytes;
			if (totalBytes > MAX_TOTAL_MANIFEST_COMPRESSED_BYTES) {
				context.addIssue({
					code: "custom",
					path: ["packs"],
					message: `Manifest total compressed size (${totalBytes} bytes) exceeds limit of ${MAX_TOTAL_MANIFEST_COMPRESSED_BYTES} bytes`,
				});
				return;
			}
		}
	});

export type OverlayManifest = z.infer<typeof overlayManifestSchema>;

/** Explicit overlay strategy chosen when preparing a server launch. */
export const overlayLaunchModeSchema = z.enum(["sync", "use-cached", "none"]);

export type OverlayLaunchMode = z.infer<typeof overlayLaunchModeSchema>;

/** Background manifest probe status projected to the Launcher UI per saved server. */
export type ServerOverlayProbeStatus =
	| { readonly kind: "disabled" }
	| { readonly kind: "idle" }
	| { readonly kind: "probing" }
	| { readonly kind: "none" }
	| {
			readonly kind: "ready";
			readonly packCount: number;
			readonly cachedPackCount: number;
			readonly pendingDownloadBytes: number;
	  }
	| { readonly kind: "error"; readonly message: string };

/** Snapshot of all probed server overlay statuses keyed by LauncherServer.id. */
export type ServerOverlayProbeMap = Readonly<
	Record<string, ServerOverlayProbeStatus>
>;

/** Live progress emitted while syncing packs before a client session starts. */
export interface OverlaySyncProgress {
	readonly serverId: string;
	readonly phase: "checking" | "downloading" | "converting";
	readonly packIndex: number;
	readonly packCount: number;
	readonly downloadedBytes: number;
	readonly totalBytes: number;
}

/** Terminal result returned by Electron main when preparing overlays before Play. */
export type OverlayPrepareResult =
	| { readonly kind: "ready"; readonly overlayCount: number }
	| { readonly kind: "cancelled" }
	| {
			readonly kind: "failed";
			readonly message: string;
			readonly canUseCached: boolean;
	  };

/** Summary of locally cached overlay .hba packs across all servers. */
export interface OverlayCacheStats {
	readonly packCount: number;
	readonly totalBytes: number;
}

/** Human-readable byte size formatting shared by Launcher overlay progress and cache views. */
export function formatOverlayBytes(bytes: number): string {
	if (bytes < 1024) return `${bytes} B`;
	if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
	if (bytes < 1024 * 1024 * 1024)
		return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
	return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}
