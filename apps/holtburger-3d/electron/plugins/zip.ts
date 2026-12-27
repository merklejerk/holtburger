import { inflateRawSync } from "node:zlib";
import {
	PLUGIN_ZIP_MAX_ENTRIES,
	PLUGIN_ZIP_MAX_UNCOMPRESSED_BYTES,
} from "../../src/app/plugins/plugin-manifest-contract.js";

const EOCD_SIGNATURE = 0x06054b50;
const CENTRAL_DIR_SIGNATURE = 0x02014b50;
const LOCAL_FILE_SIGNATURE = 0x04034b50;
const METHOD_STORE = 0;
const METHOD_DEFLATE = 8;
const UNIX_FILE_TYPE_MASK = 0o170000;
const UNIX_SYMLINK_TYPE = 0o120000;

export interface ExtractedZipEntry {
	/** Normalized POSIX relative path inside the archive (never starts with `/` or contains `..`). */
	readonly path: string;
	readonly data: Uint8Array;
}

/** Validates and normalizes an archive member path to prevent zip-slip and traversal attacks. */
function normalizeSafeArchivePath(rawName: string): string {
	if (rawName.length === 0) {
		throw new Error("Archive contains an entry with an empty path");
	}
	if (rawName.includes("\0")) {
		throw new Error("Archive entry path contains a NUL byte");
	}
	if (rawName.includes("\\")) {
		throw new Error(
			`Archive entry '${rawName}' uses disallowed backslash separators`,
		);
	}
	if (rawName.startsWith("/") || /^[a-zA-Z]:/.test(rawName)) {
		throw new Error(`Archive entry '${rawName}' uses an absolute path`);
	}
	const segments = rawName.split("/");
	const normalized: string[] = [];
	for (const segment of segments) {
		if (segment === "" || segment === ".") continue;
		if (segment === "..") {
			throw new Error(
				`Archive entry '${rawName}' escapes target directory via '..'`,
			);
		}
		normalized.push(segment);
	}
	if (normalized.length === 0) {
		throw new Error(`Archive entry '${rawName}' resolves to an empty path`);
	}
	return normalized.join("/");
}

function findEndOfCentralDirectory(buffer: Buffer): number {
	const minOffset = Math.max(0, buffer.length - 65_557);
	for (let offset = buffer.length - 22; offset >= minOffset; offset -= 1) {
		if (buffer.readUInt32LE(offset) === EOCD_SIGNATURE) {
			const commentLength = buffer.readUInt16LE(offset + 20);
			if (offset + 22 + commentLength === buffer.length) {
				return offset;
			}
		}
	}
	throw new Error(
		"Invalid zip archive: missing End of Central Directory record",
	);
}

/**
 * Extracts a `.zip` / `.hbplugin` buffer in memory using Node's built-in `zlib`, rejecting
 * symlinks, path traversal, unsupported compression methods, and excessive entry/byte counts.
 */
export function extractSafePluginZip(
	zipBytes: Uint8Array,
	limits: {
		readonly maxEntries?: number;
		readonly maxUncompressedBytes?: number;
	} = {},
): ExtractedZipEntry[] {
	const maxEntries = limits.maxEntries ?? PLUGIN_ZIP_MAX_ENTRIES;
	const maxUncompressedBytes =
		limits.maxUncompressedBytes ?? PLUGIN_ZIP_MAX_UNCOMPRESSED_BYTES;
	const buffer = Buffer.from(
		zipBytes.buffer,
		zipBytes.byteOffset,
		zipBytes.byteLength,
	);
	if (buffer.length < 22) {
		throw new Error("Invalid zip archive: file is too small");
	}

	const eocdOffset = findEndOfCentralDirectory(buffer);
	const totalEntries = buffer.readUInt16LE(eocdOffset + 10);
	const centralDirSize = buffer.readUInt32LE(eocdOffset + 12);
	const centralDirOffset = buffer.readUInt32LE(eocdOffset + 16);

	if (totalEntries > maxEntries) {
		throw new Error(
			`Archive contains ${totalEntries} entries (limit is ${maxEntries})`,
		);
	}
	if (centralDirOffset + centralDirSize > eocdOffset) {
		throw new Error("Invalid zip archive: central directory exceeds bounds");
	}

	const entries: ExtractedZipEntry[] = [];
	const seenPaths = new Set<string>();
	let cursor = centralDirOffset;
	let totalUncompressed = 0;

	for (let index = 0; index < totalEntries; index += 1) {
		if (cursor + 46 > centralDirOffset + centralDirSize) {
			throw new Error("Invalid zip archive: truncated central directory entry");
		}
		if (buffer.readUInt32LE(cursor) !== CENTRAL_DIR_SIGNATURE) {
			throw new Error("Invalid zip archive: bad central directory signature");
		}
		const versionMadeBy = buffer.readUInt16LE(cursor + 4);
		const flags = buffer.readUInt16LE(cursor + 8);
		const method = buffer.readUInt16LE(cursor + 10);
		const compressedSize = buffer.readUInt32LE(cursor + 20);
		const uncompressedSize = buffer.readUInt32LE(cursor + 24);
		const fileNameLength = buffer.readUInt16LE(cursor + 28);
		const extraLength = buffer.readUInt16LE(cursor + 30);
		const commentLength = buffer.readUInt16LE(cursor + 32);
		const externalAttrs = buffer.readUInt32LE(cursor + 38);
		const localHeaderOffset = buffer.readUInt32LE(cursor + 42);

		if ((flags & 0x01) !== 0) {
			throw new Error("Encrypted zip archives are not supported");
		}
		const nameStart = cursor + 46;
		const nameEnd = nameStart + fileNameLength;
		if (nameEnd > centralDirOffset + centralDirSize) {
			throw new Error("Invalid zip archive: truncated entry filename");
		}
		const rawName = buffer.toString("utf8", nameStart, nameEnd);
		cursor = nameEnd + extraLength + commentLength;

		// Reject Unix symlinks (external attribute high 16 bits hold POSIX mode when host OS == 3).
		const hostOs = versionMadeBy >> 8;
		if (hostOs === 3) {
			const unixMode = (externalAttrs >>> 16) & UNIX_FILE_TYPE_MASK;
			if (unixMode === UNIX_SYMLINK_TYPE) {
				throw new Error(`Archive entry '${rawName}' is a disallowed symlink`);
			}
		}

		// Directory entries carry no file bytes; still validate their path segments.
		if (rawName.endsWith("/")) {
			if (rawName !== "/") {
				normalizeSafeArchivePath(rawName.slice(0, -1));
			}
			continue;
		}

		const safePath = normalizeSafeArchivePath(rawName);
		if (seenPaths.has(safePath)) {
			throw new Error(`Archive contains duplicate entry '${safePath}'`);
		}
		seenPaths.add(safePath);

		if (localHeaderOffset + 30 > buffer.length) {
			throw new Error(
				`Invalid zip archive: bad local header for '${safePath}'`,
			);
		}
		if (buffer.readUInt32LE(localHeaderOffset) !== LOCAL_FILE_SIGNATURE) {
			throw new Error(
				`Invalid zip archive: bad local signature for '${safePath}'`,
			);
		}
		const localNameLen = buffer.readUInt16LE(localHeaderOffset + 26);
		const localExtraLen = buffer.readUInt16LE(localHeaderOffset + 28);
		const dataStart = localHeaderOffset + 30 + localNameLen + localExtraLen;
		const dataEnd = dataStart + compressedSize;
		if (dataEnd > buffer.length) {
			throw new Error(
				`Invalid zip archive: truncated payload for '${safePath}'`,
			);
		}

		totalUncompressed += uncompressedSize;
		if (totalUncompressed > maxUncompressedBytes) {
			throw new Error(
				`Archive exceeds maximum uncompressed size of ${maxUncompressedBytes} bytes`,
			);
		}

		const compressedSlice = buffer.subarray(dataStart, dataEnd);
		let data: Buffer;
		if (method === METHOD_STORE) {
			data = Buffer.from(compressedSlice);
		} else if (method === METHOD_DEFLATE) {
			data = inflateRawSync(compressedSlice, {
				maxOutputLength: Math.min(
					uncompressedSize + 1024,
					maxUncompressedBytes,
				),
			});
		} else {
			throw new Error(
				`Archive entry '${safePath}' uses unsupported compression method ${method}`,
			);
		}

		if (data.length !== uncompressedSize) {
			throw new Error(
				`Archive entry '${safePath}' uncompressed size mismatch (expected ${uncompressedSize}, got ${data.length})`,
			);
		}
		entries.push({ path: safePath, data });
	}

	// Strip a single common top-level wrapper folder when manifest.json is nested one level down.
	if (
		!entries.some((entry) => entry.path === "manifest.json") &&
		entries.length > 0
	) {
		const firstRoot = entries[0].path.split("/")[0];
		const prefix = `${firstRoot}/`;
		if (
			entries.every((entry) => entry.path.startsWith(prefix)) &&
			entries.some((entry) => entry.path === `${prefix}manifest.json`)
		) {
			return entries.map((entry) => ({
				path: entry.path.slice(prefix.length),
				data: entry.data,
			}));
		}
	}

	return entries;
}
