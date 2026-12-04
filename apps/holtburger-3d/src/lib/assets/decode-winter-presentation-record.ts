import { z } from "zod";
import type { DatAssetId } from "../game/game-types";

const MAGIC = "HBWN";
const HEADER_LENGTH = 12;
const RECORD_LABEL = "Winter presentation record";

const datId = z
	.string()
	.regex(/^0x[0-9a-fA-F]{8}$/, "Expected 8-digit hex DAT id.");

const manifestSchema = z.object({
	transport: z.literal("holtburger-winter-presentation-record"),
	snowWeatherScriptId: datId.nullable(),
	snowySetupIds: z.array(datId),
	hideInGenerated: z.array(datId),
	frostTextureIds: z.array(datId),
});

type WinterPresentationRecordManifest = z.infer<typeof manifestSchema>;

/**
 * Closed regional winter presentation rules bundle, fetched lazily on first winter activation.
 *
 * Carries only setup/texture classifications and the falling-snow script DID so toggling or
 * retuning winter presentation across resident landblocks requires no additional host requests.
 */
export interface WinterPresentationBundle {
	/** Authentic pre-snowy tree SetupModel DIDs excluded from procedural snow frosting/caps. */
	readonly snowySetupIds: ReadonlySet<DatAssetId>;
	/** Non-collider static summer scenery SetupModel DIDs hidden in Generated layers only. */
	readonly hideInGenerated: ReadonlySet<DatAssetId>;
	/** Foliage SurfaceTexture DIDs (`0x05xxxxxx`) eligible for snow dusting on snow terrain. */
	readonly frostTextureIds: ReadonlySet<DatAssetId>;
	/** Authentic DAT falling-snow PhysicsScript DID (0x33000113), when present in archive. */
	readonly snowWeatherScriptId: DatAssetId | null;
}

/** Decode and validate the closed winter presentation rules record (`HBWN`). */
export function decodeWinterPresentationRecord(
	response: Uint8Array,
): WinterPresentationBundle {
	if (response.byteLength < HEADER_LENGTH) {
		throw new Error(`${RECORD_LABEL} is shorter than its binary header.`);
	}
	const view = new DataView(
		response.buffer,
		response.byteOffset,
		response.byteLength,
	);
	const magic = new TextDecoder().decode(response.subarray(0, 4));
	if (magic !== MAGIC) {
		throw new Error(`Unexpected winter presentation record magic ${magic}.`);
	}
	const manifestLength = view.getUint32(4, true);
	const totalLength = view.getUint32(8, true);
	if (totalLength !== response.byteLength) {
		throw new Error(
			`${RECORD_LABEL} length is ${response.byteLength}; header declares ${totalLength}.`,
		);
	}
	const manifestEnd = HEADER_LENGTH + manifestLength;
	if (manifestEnd > response.byteLength) {
		throw new Error(`${RECORD_LABEL} manifest exceeds the binary response.`);
	}
	const manifest = parseManifest(
		new TextDecoder().decode(response.subarray(HEADER_LENGTH, manifestEnd)),
	);

	return {
		snowySetupIds: normalizedIdSet(manifest.snowySetupIds),
		hideInGenerated: normalizedIdSet(manifest.hideInGenerated),
		frostTextureIds: normalizedIdSet(manifest.frostTextureIds),
		snowWeatherScriptId:
			manifest.snowWeatherScriptId === null
				? null
				: (manifest.snowWeatherScriptId.toLowerCase() as DatAssetId),
	};
}

function normalizedIdSet(ids: readonly string[]): ReadonlySet<DatAssetId> {
	const set = new Set<DatAssetId>();
	for (const id of ids) {
		set.add(id.toLowerCase() as DatAssetId);
	}
	return set;
}

function parseManifest(serialized: string): WinterPresentationRecordManifest {
	let value: unknown;
	try {
		value = JSON.parse(serialized);
	} catch {
		throw new Error(`${RECORD_LABEL} manifest is not valid JSON.`);
	}
	const parsed = manifestSchema.safeParse(value);
	if (!parsed.success) {
		throw new Error(
			`${RECORD_LABEL} manifest is invalid: ${parsed.error.message}`,
		);
	}
	return parsed.data;
}
