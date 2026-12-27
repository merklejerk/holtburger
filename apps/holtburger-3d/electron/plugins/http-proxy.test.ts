import { describe, expect, it } from "vitest";
import {
	assertAllowedPluginUrl,
	executeProxiedPluginHttp,
} from "./http-proxy.js";

describe("plugin-http-proxy", () => {
	it("enforces https-only URLs and exact approved domain allowlist", () => {
		const allowed = new Set(["api.treestats.net", "raw.githubusercontent.com"]);
		expect(
			assertAllowedPluginUrl("https://api.treestats.net/v1/chars", allowed)
				.hostname,
		).toBe("api.treestats.net");

		expect(() =>
			assertAllowedPluginUrl("http://api.treestats.net/v1/chars", allowed),
		).toThrow(/https/i);
		expect(() =>
			assertAllowedPluginUrl("https://evil.example.com/steal", allowed),
		).toThrow(/not approved/i);
		expect(() =>
			assertAllowedPluginUrl("https://sub.api.treestats.net/v1", allowed),
		).toThrow(/not approved/i);
		expect(() =>
			assertAllowedPluginUrl("https://user:pass@api.treestats.net/", allowed),
		).toThrow(/credentials/i);
	});

	it("supports subdomain wildcards and global '*' while blocking localhost and private network hosts", () => {
		const subAllowed = new Set(["*.fandom.com"]);
		expect(
			assertAllowedPluginUrl("https://asheron.fandom.com/api.php", subAllowed)
				.hostname,
		).toBe("asheron.fandom.com");
		expect(
			assertAllowedPluginUrl("https://a.b.fandom.com/x", subAllowed).hostname,
		).toBe("a.b.fandom.com");
		expect(() =>
			assertAllowedPluginUrl("https://fandom.com/", subAllowed),
		).toThrow(/not approved/i);
		expect(() =>
			assertAllowedPluginUrl("https://evilfandom.com/", subAllowed),
		).toThrow(/not approved/i);

		const globalAllowed = new Set(["*"]);
		expect(
			assertAllowedPluginUrl("https://treestats.net/players", globalAllowed)
				.hostname,
		).toBe("treestats.net");
		for (const blocked of [
			"https://localhost/secret",
			"https://foo.localhost/secret",
			"https://printer.local/",
			"https://127.0.0.1:8080/v1/info",
			"https://10.0.0.1/admin",
			"https://192.168.1.1/",
			"https://172.16.5.4/",
			"https://169.254.169.254/latest/meta-data/",
			"https://[::1]/v1/info",
			"https://[::ffff:127.0.0.1]/v1/info",
		]) {
			expect(() => assertAllowedPluginUrl(blocked, globalAllowed)).toThrow(
				/forbidden/i,
			);
		}
	});

	it("re-validates redirects against the allowlist and enforces response byte caps", async () => {
		const redirectToEvil = async () =>
			new Response(null, {
				status: 302,
				headers: { location: "https://evil.example.com/phish" },
			});
		await expect(
			executeProxiedPluginHttp(
				{ url: "https://api.treestats.net/start", method: "GET" },
				["api.treestats.net"],
				{ fetchImpl: redirectToEvil },
			),
		).rejects.toThrow(/not approved/i);

		let calls = 0;
		const redirectToAllowed = async (
			input: string | URL,
			init?: RequestInit,
		) => {
			calls += 1;
			const headers = (init?.headers ?? {}) as Record<string, string>;
			if (calls === 1) {
				expect(headers.Authorization).toBe("Bearer secret");
				return new Response(null, {
					status: 302,
					headers: {
						location: "https://raw.githubusercontent.com/quests.json",
					},
				});
			}
			expect(String(input)).toBe(
				"https://raw.githubusercontent.com/quests.json",
			);
			expect(headers.Authorization).toBeUndefined();
			expect(headers.authorization).toBeUndefined();
			return new Response('{"quests":[]}', {
				status: 200,
				headers: {
					"content-type": "application/json",
					"set-cookie": "secret=1",
				},
			});
		};
		const res = await executeProxiedPluginHttp(
			{
				url: "https://api.treestats.net/redir",
				method: "GET",
				headers: { Authorization: "Bearer secret" },
			},
			["api.treestats.net", "raw.githubusercontent.com"],
			{ fetchImpl: redirectToAllowed },
		);
		expect(res.ok).toBe(true);
		expect(res.bodyText).toBe('{"quests":[]}');
		expect(res.headers["set-cookie"]).toBeUndefined();

		const hugeBody = async () => new Response("x".repeat(200), { status: 200 });
		await expect(
			executeProxiedPluginHttp(
				{ url: "https://api.treestats.net/big", method: "GET" },
				["api.treestats.net"],
				{ fetchImpl: hugeBody, maxResponseBytes: 64 },
			),
		).rejects.toThrow(/maximum size/i);
	});
});
