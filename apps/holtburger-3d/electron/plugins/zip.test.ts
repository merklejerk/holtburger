import { deflateRawSync } from "node:zlib";
import { describe, expect, it } from "vitest";
import { extractSafePluginZip } from "./zip.js";

function buildTestZip(
	entries: readonly {
		readonly name: string;
		readonly content: string | Uint8Array;
		readonly deflate?: boolean;
		readonly unixMode?: number;
	}[],
): Buffer {
	const localChunks: Buffer[] = [];
	const centralChunks: Buffer[] = [];
	let offset = 0;

	for (const entry of entries) {
		const nameBuf = Buffer.from(entry.name, "utf8");
		const rawData =
			typeof entry.content === "string"
				? Buffer.from(entry.content, "utf8")
				: Buffer.from(entry.content);
		const method = entry.deflate ? 8 : 0;
		const payload = entry.deflate ? deflateRawSync(rawData) : rawData;

		const local = Buffer.alloc(30);
		local.writeUInt32LE(0x04034b50, 0);
		local.writeUInt16LE(20, 4);
		local.writeUInt16LE(0, 6);
		local.writeUInt16LE(method, 8);
		local.writeUInt32LE(payload.length, 18);
		local.writeUInt32LE(rawData.length, 22);
		local.writeUInt16LE(nameBuf.length, 26);
		localChunks.push(local, nameBuf, payload);

		const central = Buffer.alloc(46);
		central.writeUInt32LE(0x02014b50, 0);
		central.writeUInt16LE(entry.unixMode !== undefined ? (3 << 8) | 20 : 20, 4);
		central.writeUInt16LE(20, 6);
		central.writeUInt16LE(0, 8);
		central.writeUInt16LE(method, 10);
		central.writeUInt32LE(payload.length, 20);
		central.writeUInt32LE(rawData.length, 24);
		central.writeUInt16LE(nameBuf.length, 28);
		if (entry.unixMode !== undefined) {
			central.writeUInt32LE((entry.unixMode << 16) >>> 0, 38);
		}
		central.writeUInt32LE(offset, 42);
		centralChunks.push(central, nameBuf);

		offset += local.length + nameBuf.length + payload.length;
	}

	const centralDir = Buffer.concat(centralChunks);
	const eocd = Buffer.alloc(22);
	eocd.writeUInt32LE(0x06054b50, 0);
	eocd.writeUInt16LE(entries.length, 8);
	eocd.writeUInt16LE(entries.length, 10);
	eocd.writeUInt32LE(centralDir.length, 12);
	eocd.writeUInt32LE(offset, 16);

	return Buffer.concat([...localChunks, centralDir, eocd]);
}

describe("extractSafePluginZip", () => {
	it("extracts stored and deflated entries and strips a single wrapper root", () => {
		const zip = buildTestZip([
			{
				name: "my-plugin/manifest.json",
				content: '{"id":"demo"}',
				deflate: true,
			},
			{ name: "my-plugin/plugin.js", content: "console.log('hi');" },
		]);
		const extracted = extractSafePluginZip(zip);
		expect(extracted.map((e) => e.path)).toEqual([
			"manifest.json",
			"plugin.js",
		]);
		expect(Buffer.from(extracted[0].data).toString("utf8")).toBe(
			'{"id":"demo"}',
		);
		expect(Buffer.from(extracted[1].data).toString("utf8")).toBe(
			"console.log('hi');",
		);
	});

	it("rejects zip-slip traversal, backslashes, absolute paths, and symlinks", () => {
		for (const badName of [
			"../escape.js",
			"a/../../escape.js",
			"/etc/passwd",
			"C:/Windows/evil.js",
			"sub\\evil.js",
		]) {
			const zip = buildTestZip([{ name: badName, content: "nope" }]);
			expect(() => extractSafePluginZip(zip)).toThrow();
		}

		const symlinkZip = buildTestZip([
			{ name: "link.js", content: "/etc/passwd", unixMode: 0o120777 },
		]);
		expect(() => extractSafePluginZip(symlinkZip)).toThrow(/symlink/i);
	});

	it("enforces entry count and uncompressed byte limits", () => {
		const zip = buildTestZip([
			{ name: "a.txt", content: "12345" },
			{ name: "b.txt", content: "67890" },
		]);
		expect(() => extractSafePluginZip(zip, { maxEntries: 1 })).toThrow(
			/entries/i,
		);
		expect(() =>
			extractSafePluginZip(zip, { maxUncompressedBytes: 8 }),
		).toThrow(/uncompressed/i);
	});
});
