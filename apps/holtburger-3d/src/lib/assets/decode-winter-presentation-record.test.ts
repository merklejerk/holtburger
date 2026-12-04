import { describe, expect, it } from "vitest";
import type { DatAssetId } from "../game/game-types";
import { decodeWinterPresentationRecord } from "./decode-winter-presentation-record";

interface BuildWinterRecordOptions {
	readonly magic?: string;
	readonly snowWeatherScriptId?: string | null;
	readonly snowySetupIds?: readonly string[];
	readonly hideInGenerated?: readonly string[];
	readonly frostTextureIds?: readonly string[];
}

function buildWinterRecord(options: BuildWinterRecordOptions = {}): Uint8Array {
	const manifest = {
		transport: "holtburger-winter-presentation-record",
		snowWeatherScriptId:
			options.snowWeatherScriptId === undefined
				? "0x33000113"
				: options.snowWeatherScriptId,
		snowySetupIds: options.snowySetupIds ?? ["0x020003A7"],
		hideInGenerated: options.hideInGenerated ?? ["0x020007A2"],
		frostTextureIds: options.frostTextureIds ?? ["0x05002B8B"],
	};

	const manifestBytes = new TextEncoder().encode(JSON.stringify(manifest));
	const headerLength = 12;
	const paddedManifest = new Uint8Array(
		Math.ceil((headerLength + manifestBytes.length) / 4) * 4 - headerLength,
	);
	paddedManifest.fill(0x20);
	paddedManifest.set(manifestBytes);
	const response = new Uint8Array(headerLength + paddedManifest.length);
	response.set(new TextEncoder().encode(options.magic ?? "HBWN"));
	new DataView(response.buffer).setUint32(4, paddedManifest.length, true);
	new DataView(response.buffer).setUint32(8, response.length, true);
	response.set(paddedManifest, headerLength);
	return response;
}

describe("decodeWinterPresentationRecord", () => {
	it("decodes normalized snowy setup IDs, hide rules, foliage texture IDs, and snowfall script", () => {
		const bundle = decodeWinterPresentationRecord(buildWinterRecord());

		expect(bundle.snowWeatherScriptId).toBe("0x33000113");
		expect(bundle.snowySetupIds.has("0x020003a7" as DatAssetId)).toBe(true);
		expect(bundle.hideInGenerated.has("0x020007a2" as DatAssetId)).toBe(true);
		expect(bundle.frostTextureIds.has("0x05002b8b" as DatAssetId)).toBe(true);
	});

	it("accepts a null snowfall script DID when absent from the archive", () => {
		const bundle = decodeWinterPresentationRecord(
			buildWinterRecord({ snowWeatherScriptId: null }),
		);

		expect(bundle.snowWeatherScriptId).toBeNull();
	});

	it("rejects wrong binary magic", () => {
		expect(() =>
			decodeWinterPresentationRecord(buildWinterRecord({ magic: "HBSK" })),
		).toThrow("Unexpected winter presentation record magic HBSK.");
	});

	it("rejects malformed DAT identifiers in manifest sets", () => {
		expect(() =>
			decodeWinterPresentationRecord(
				buildWinterRecord({ frostTextureIds: ["not-a-dat-id"] }),
			),
		).toThrow("Winter presentation record manifest is invalid");
	});
});
