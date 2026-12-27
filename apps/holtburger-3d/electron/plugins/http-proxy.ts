import { isIP } from "node:net";
import {
	pluginHttpRequestSchema,
	type PluginHttpResponse,
} from "../../src/app/plugins/plugin-ipc-contract.js";
import { isForbiddenLocalDomain } from "../../src/app/plugins/plugin-manifest-contract.js";

/** Default timeout for proxied plugin HTTPS requests (10 seconds). */
const PLUGIN_HTTP_DEFAULT_TIMEOUT_MS = 10_000;
/** Hard upper bound on proxied plugin HTTPS request timeout (30 seconds). */
const PLUGIN_HTTP_MAX_TIMEOUT_MS = 30_000;
/** Hard upper bound on proxied plugin HTTP response body size (2 MiB). */
const PLUGIN_HTTP_MAX_RESPONSE_BYTES = 2 * 1024 * 1024;
/** Maximum redirect hops followed while re-validating every target host against the allowlist. */
const PLUGIN_HTTP_MAX_REDIRECTS = 5;

const BLOCKED_REQUEST_HEADERS = new Set([
	"host",
	"connection",
	"content-length",
	"cookie",
	"origin",
	"referer",
	"proxy-authorization",
	"transfer-encoding",
	"upgrade",
]);

export type PluginFetchImpl = (
	input: string | URL,
	init?: RequestInit,
) => Promise<Response>;

function isPrivateIpv4(ip: string): boolean {
	const parts = ip.split(".").map(Number);
	if (
		parts.length !== 4 ||
		parts.some((n) => !Number.isInteger(n) || n < 0 || n > 255)
	) {
		return true;
	}
	const [a, b] = parts;
	return (
		a === 0 ||
		a === 10 ||
		a === 127 ||
		(a === 100 && b >= 64 && b <= 127) ||
		(a === 169 && b === 254) ||
		(a === 172 && b >= 16 && b <= 31) ||
		(a === 192 && b === 168) ||
		a >= 224
	);
}

/** Rejects localhost, local-network domains, and loopback/private/link-local IP literals. */
function isBlockedLocalOrPrivateHost(rawHostname: string): boolean {
	const normalized = rawHostname.toLowerCase().replace(/\.+$/, "");
	if (normalized === "" || isForbiddenLocalDomain(normalized)) {
		return true;
	}
	const bare =
		normalized.startsWith("[") && normalized.endsWith("]")
			? normalized.slice(1, -1)
			: normalized;
	const ipVersion = isIP(bare);
	if (ipVersion === 4) {
		return isPrivateIpv4(bare);
	}
	if (ipVersion === 6) {
		if (bare === "::" || bare === "::1") return true;
		if (bare.startsWith("::ffff:")) {
			const mapped = bare.slice("::ffff:".length);
			if (isIP(mapped) === 4) return isPrivateIpv4(mapped);
			const hexMatch = /^([0-9a-f]{1,4}):([0-9a-f]{1,4})$/.exec(mapped);
			if (hexMatch !== null) {
				const hi = parseInt(hexMatch[1], 16);
				const lo = parseInt(hexMatch[2], 16);
				return isPrivateIpv4(
					`${(hi >> 8) & 0xff}.${hi & 0xff}.${(lo >> 8) & 0xff}.${lo & 0xff}`,
				);
			}
			return true;
		}
		const firstHextet = parseInt(bare.split(":")[0] || "0", 16);
		// Unique local (fc00::/7), link-local (fe80::/10), multicast (ff00::/8).
		return (
			(firstHextet & 0xfe00) === 0xfc00 ||
			(firstHextet & 0xffc0) === 0xfe80 ||
			(firstHextet & 0xff00) === 0xff00
		);
	}
	return false;
}

function matchesApprovedDomain(
	hostname: string,
	approvedDomains: ReadonlySet<string>,
): boolean {
	if (approvedDomains.has("*") || approvedDomains.has(hostname)) {
		return true;
	}
	for (const pattern of approvedDomains) {
		if (!pattern.startsWith("*.")) continue;
		const suffix = pattern.slice(1); // ".example.com"
		if (hostname.endsWith(suffix) && hostname.length > suffix.length) {
			return true;
		}
	}
	return false;
}

/** Validates that a URL is HTTPS, public (not localhost/private LAN), and matched by the allowlist. */
export function assertAllowedPluginUrl(
	rawUrl: string,
	approvedDomains: ReadonlySet<string>,
): URL {
	let parsed: URL;
	try {
		parsed = new URL(rawUrl);
	} catch {
		throw new Error(`Invalid URL '${rawUrl}'`);
	}
	if (parsed.protocol !== "https:") {
		throw new Error(
			`Plugin HTTP requests must use https:// (got '${parsed.protocol}')`,
		);
	}
	if (parsed.username !== "" || parsed.password !== "") {
		throw new Error("Plugin HTTP URLs must not embed credentials");
	}
	const hostname = parsed.hostname.toLowerCase().replace(/\.+$/, "");
	if (isBlockedLocalOrPrivateHost(hostname)) {
		throw new Error(
			`Outbound requests to localhost or private network host '${hostname}' are forbidden`,
		);
	}
	if (!matchesApprovedDomain(hostname, approvedDomains)) {
		throw new Error(
			`Outbound internet domain '${hostname}' is not approved for this plugin`,
		);
	}
	return parsed;
}

function sanitizeRequestHeaders(
	headers: Readonly<Record<string, string>> | undefined,
): Record<string, string> {
	const cleaned: Record<string, string> = {
		"User-Agent": "Holtburger3D-PluginProxy/1",
	};
	if (headers === undefined) return cleaned;
	for (const [key, value] of Object.entries(headers)) {
		const lower = key.trim().toLowerCase();
		if (lower === "" || BLOCKED_REQUEST_HEADERS.has(lower)) continue;
		cleaned[key.trim()] = value;
	}
	return cleaned;
}

async function readBoundedResponseText(
	response: Response,
	maxBytes: number,
): Promise<string> {
	const declaredLength = response.headers.get("content-length");
	if (declaredLength !== null) {
		const parsedLength = Number(declaredLength);
		if (Number.isFinite(parsedLength) && parsedLength > maxBytes) {
			throw new Error(
				`HTTP response exceeds maximum size of ${maxBytes} bytes`,
			);
		}
	}
	const body = response.body;
	if (body === null) return "";
	const reader = body.getReader();
	const chunks: Uint8Array[] = [];
	let totalBytes = 0;
	try {
		for (;;) {
			const { done, value } = await reader.read();
			if (done) break;
			if (value === undefined) continue;
			totalBytes += value.byteLength;
			if (totalBytes > maxBytes) {
				await reader.cancel();
				throw new Error(
					`HTTP response exceeds maximum size of ${maxBytes} bytes`,
				);
			}
			chunks.push(value);
		}
	} finally {
		reader.releaseLock();
	}
	return Buffer.concat(chunks, totalBytes).toString("utf8");
}

/**
 * Executes an HTTPS request strictly on behalf of a plugin whose manifest domains have been
 * approved by the user. Every redirect hop is re-validated against the same domain allowlist.
 */
export async function executeProxiedPluginHttp(
	rawRequest: unknown,
	approvedDomains: readonly string[],
	options: {
		readonly fetchImpl?: PluginFetchImpl;
		readonly maxResponseBytes?: number;
	} = {},
): Promise<PluginHttpResponse> {
	const request = pluginHttpRequestSchema.parse(rawRequest);
	const domainSet = new Set(
		approvedDomains.map((domain) => domain.trim().toLowerCase()),
	);
	const fetchImpl = options.fetchImpl ?? globalThis.fetch;
	const maxResponseBytes =
		options.maxResponseBytes ?? PLUGIN_HTTP_MAX_RESPONSE_BYTES;
	const timeoutMs = Math.min(
		request.timeoutMs ?? PLUGIN_HTTP_DEFAULT_TIMEOUT_MS,
		PLUGIN_HTTP_MAX_TIMEOUT_MS,
	);

	let currentUrl = assertAllowedPluginUrl(request.url, domainSet);
	let currentMethod = request.method;
	let currentBody = request.body;
	let currentHeaders = sanitizeRequestHeaders(request.headers);

	const controller = new AbortController();
	const timer = setTimeout(() => controller.abort(), timeoutMs);
	try {
		for (let hop = 0; hop <= PLUGIN_HTTP_MAX_REDIRECTS; hop += 1) {
			const response = await fetchImpl(currentUrl.toString(), {
				method: currentMethod,
				headers: currentHeaders,
				body: currentMethod === "GET" ? undefined : currentBody,
				redirect: "manual",
				signal: controller.signal,
			});

			if (
				response.status >= 300 &&
				response.status < 400 &&
				response.headers.has("location")
			) {
				void response.body?.cancel();
				if (hop === PLUGIN_HTTP_MAX_REDIRECTS) {
					throw new Error(
						`Too many redirects (exceeded ${PLUGIN_HTTP_MAX_REDIRECTS})`,
					);
				}
				const location = response.headers.get("location") ?? "";
				const nextUrl = new URL(location, currentUrl);
				const validatedNext = assertAllowedPluginUrl(
					nextUrl.toString(),
					domainSet,
				);
				if (validatedNext.origin !== currentUrl.origin) {
					currentHeaders = Object.fromEntries(
						Object.entries(currentHeaders).filter(
							([key]) => key.toLowerCase() !== "authorization",
						),
					);
				}
				currentUrl = validatedNext;
				if (
					response.status === 303 ||
					response.status === 301 ||
					response.status === 302
				) {
					currentMethod = "GET";
					currentBody = undefined;
				}
				continue;
			}

			const responseHeaders: Record<string, string> = {};
			response.headers.forEach((value, key) => {
				if (key.toLowerCase() !== "set-cookie") {
					responseHeaders[key.toLowerCase()] = value;
				}
			});
			const bodyText = await readBoundedResponseText(
				response,
				maxResponseBytes,
			);
			return {
				ok: response.ok,
				status: response.status,
				headers: responseHeaders,
				bodyText,
			};
		}
		throw new Error("Redirect loop terminated unexpectedly");
	} catch (error: unknown) {
		if (error instanceof Error && error.name === "AbortError") {
			throw new Error(`HTTP request timed out after ${timeoutMs}ms`, {
				cause: error,
			});
		}
		throw error;
	} finally {
		clearTimeout(timer);
	}
}
