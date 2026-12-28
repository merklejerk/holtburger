import { mkdir, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
	evaluatePluginCompatibility,
	HOST_PLUGIN_API,
	pluginIdSchema,
	pluginManifestSchema,
	pluginNetworkDomainSchema,
} from "../../src/app/plugins/plugin-manifest-contract.js";
import { validatePluginSurfaceSpec } from "../../src/app/plugins/plugin-ui-contract.js";
import {
	isPluginEffectivelyEnabled,
	PluginStore,
	validateAndEncodePluginSvgIcon,
} from "./store.js";

const tempDirs: string[] = [];

afterEach(async () => {
	while (tempDirs.length > 0) {
		const dir = tempDirs.pop();
		if (dir !== undefined) await rm(dir, { recursive: true, force: true });
	}
});

describe("PluginStore & contracts", () => {
	it("links a dev folder, tracks per-server enablement, approves domains, and loads assets safely", async () => {
		const base = await mkdtemp(join(tmpdir(), "hb-plugin-store-"));
		tempDirs.push(base);
		const devDir = join(base, "dev-oracle");
		await mkdir(join(devDir, "data"), { recursive: true });
		await writeFile(
			join(devDir, "manifest.json"),
			JSON.stringify({
				id: "oracle-mini",
				name: "Oracle Mini",
				version: "0.1.0",
				pluginApi: HOST_PLUGIN_API,
				liveApi: "^3.0.0",
				network: ["raw.githubusercontent.com"],
			}),
		);
		await writeFile(join(devDir, "plugin.js"), "h3d.log('ready');");
		await writeFile(join(devDir, "data", "quests.json"), '{"count":3}');

		const store = new PluginStore(join(base, "user-plugins"));
		await store.load();
		const { record, manifest } = await store.linkDevFolder(devDir);
		expect(manifest.id).toBe("oracle-mini");
		expect(record.origin.kind).toBe("dev-folder");
		expect(await store.readEntrySource(record, manifest)).toContain("ready");
		expect(await store.readAssetText(record, "quests.json")).toBe(
			'{"count":3}',
		);
		await expect(
			store.readAssetText(record, "../manifest.json"),
		).rejects.toThrow();

		await store.setEnabled("oracle-mini", false, "server", "levistras:9000");
		await store.approveDomains("oracle-mini", ["raw.githubusercontent.com"]);

		const reloaded = new PluginStore(join(base, "user-plugins"));
		await reloaded.load();
		const [loaded] = await reloaded.loadAllRecords();
		expect(loaded.manifest?.id).toBe("oracle-mini");
		expect(isPluginEffectivelyEnabled(loaded.record, "levistras:9000")).toBe(
			false,
		);
		expect(isPluginEffectivelyEnabled(loaded.record, "coldeve:9000")).toBe(
			true,
		);
		expect(loaded.record.approvedDomains).toEqual([
			"raw.githubusercontent.com",
		]);
	});

	it("fails loudly on pluginApi and liveApi version mismatches", () => {
		expect(
			evaluatePluginCompatibility(
				{ pluginApi: HOST_PLUGIN_API, liveApi: "^3.0.0" },
				"3.0.0",
			).kind,
		).toBe("compatible");

		const apiMismatch = evaluatePluginCompatibility(
			{ pluginApi: HOST_PLUGIN_API + 1, liveApi: "^3.0.0" },
			"3.0.0",
		);
		expect(apiMismatch.kind).toBe("incompatible");

		const liveMismatch = evaluatePluginCompatibility(
			{ pluginApi: HOST_PLUGIN_API, liveApi: "^3.1.0" },
			"3.0.0",
		);
		expect(liveMismatch.kind).toBe("incompatible");
	});

	it("validates declarative UI trees and rejects non-https external links", () => {
		const valid = validatePluginSurfaceSpec({
			surfaceId: "main",
			mode: "window",
			title: "Test",
			tree: {
				kind: "col",
				children: [
					{
						kind: "text",
						text: "Wiki",
						externalUrl: "https://asheron.fandom.com/wiki/Home",
					},
				],
			},
		});
		expect(valid.spec.surfaceId).toBe("main");

		expect(() =>
			validatePluginSurfaceSpec({
				surfaceId: "main",
				mode: "window",
				title: "Bad",
				tree: {
					kind: "text",
					text: "Oops",
					externalUrl: "javascript:alert(1)",
				},
			}),
		).toThrow();
	});

	it("encodes valid monochrome SVG icons and rejects active content or external URLs", () => {
		const validSvg =
			'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4 4h16v16H4z"/></svg>';
		const dataUrl = validateAndEncodePluginSvgIcon(validSvg);
		expect(dataUrl.startsWith("data:image/svg+xml;base64,")).toBe(true);

		expect(() =>
			validateAndEncodePluginSvgIcon(
				'<svg viewBox="0 0 24 24"><script>alert(1)</script></svg>',
			),
		).toThrow(/forbidden/);
		expect(() =>
			validateAndEncodePluginSvgIcon(
				'<svg viewBox="0 0 24 24" onload="alert(1)"><rect width="10" height="10"/></svg>',
			),
		).toThrow(/forbidden/);
		expect(() =>
			validateAndEncodePluginSvgIcon(
				'<svg viewBox="0 0 24 24"><image href="https://evil.example/x.png"/></svg>',
			),
		).toThrow(/forbidden/);
		expect(() =>
			validateAndEncodePluginSvgIcon('<svg><path d="M0 0"/></svg>'),
		).toThrow(/viewBox/);
	});

	it("validates optional manifest.primary triggers and rejects unknown actionIds", () => {
		const base = {
			id: "primary-check",
			name: "Primary Check",
			version: "1.0.0",
			pluginApi: HOST_PLUGIN_API,
			liveApi: "^3.0.0",
		};
		expect(
			pluginManifestSchema.parse({
				...base,
				primary: { kind: "surface", surfaceId: "main", label: "Main" },
			}).primary,
		).toEqual({ kind: "surface", surfaceId: "main", label: "Main" });

		expect(
			pluginManifestSchema.parse({
				...base,
				actions: [{ id: "open-ui", label: "Open" }],
				primary: { kind: "action", actionId: "open-ui" },
			}).primary,
		).toEqual({ kind: "action", actionId: "open-ui" });

		expect(() =>
			pluginManifestSchema.parse({
				...base,
				actions: [{ id: "open-ui", label: "Open" }],
				primary: { kind: "action", actionId: "missing-action" },
			}),
		).toThrow(/missing-action/);
	});

	it("validates button icon variants (builtin, custom, dat) and rejects empty buttons", () => {
		const spec = validatePluginSurfaceSpec({
			surfaceId: "bar",
			mode: "overlay",
			title: "Quick Bar",
			clickThrough: true,
			tree: {
				kind: "row",
				children: [
					{
						kind: "button",
						icon: { kind: "builtin", name: "reset" },
						title: "Reset",
						onClick: "reset",
					},
					{
						kind: "button",
						icon: { kind: "custom", name: "portal" },
						title: "Portal",
						onClick: "portal",
					},
					{
						kind: "button",
						icon: { kind: "dat", iconId: 0x06001100, size: 24 },
						label: "Recall",
						onClick: "recall",
					},
				],
			},
		});
		expect(spec.spec.surfaceId).toBe("bar");

		expect(() =>
			validatePluginSurfaceSpec({
				surfaceId: "bad",
				mode: "window",
				title: "Bad",
				tree: {
					kind: "button",
					onClick: "noop",
				},
			}),
		).toThrow(/label or an icon/);
	});

	it("loads and encodes named manifest.icons SVG files alongside manifest.icon", async () => {
		const base = await mkdtemp(join(tmpdir(), "hb-plugin-icons-"));
		tempDirs.push(base);
		const devDir = join(base, "icon-plugin");
		await mkdir(join(devDir, "icons"), { recursive: true });
		await writeFile(
			join(devDir, "manifest.json"),
			JSON.stringify({
				id: "icon-plugin",
				name: "Icon Plugin",
				version: "0.1.0",
				icon: "icon.svg",
				icons: { portal: "icons/portal.svg" },
				pluginApi: HOST_PLUGIN_API,
				liveApi: "^3.0.0",
			}),
		);
		await writeFile(join(devDir, "plugin.js"), "h3d.log('ok');");
		await writeFile(
			join(devDir, "icon.svg"),
			'<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="8"/></svg>',
		);
		await writeFile(
			join(devDir, "icons", "portal.svg"),
			'<svg viewBox="0 0 24 24"><path d="M4 12h16"/></svg>',
		);

		const store = new PluginStore(join(base, "user-plugins"));
		await store.load();
		await store.linkDevFolder(devDir);
		const [loaded] = await store.loadAllRecords();
		expect(loaded.iconDataUrl?.startsWith("data:image/svg+xml;base64,")).toBe(
			true,
		);
		expect(
			loaded.customIconDataUrls.portal?.startsWith(
				"data:image/svg+xml;base64,",
			),
		).toBe(true);
	});

	it("accepts reverse-DNS and simple plugin IDs while rejecting unsafe dot patterns", () => {
		expect(pluginIdSchema.parse("com.example.quest-log")).toBe(
			"com.example.quest-log",
		);
		expect(pluginIdSchema.parse("org.holtburger.vitals_overlay")).toBe(
			"org.holtburger.vitals_overlay",
		);
		expect(pluginIdSchema.parse("my-plugin")).toBe("my-plugin");

		expect(() => pluginIdSchema.parse("com..evil")).toThrow();
		expect(() => pluginIdSchema.parse(".leading-dot")).toThrow();
		expect(() => pluginIdSchema.parse("trailing-dot.")).toThrow();
		expect(() => pluginIdSchema.parse("..")).toThrow();
		expect(() => pluginIdSchema.parse("com.Author.Upper")).toThrow();
	});

	it("accepts exact domains, subdomain wildcards, and '*' while rejecting malformed or local patterns", () => {
		expect(pluginNetworkDomainSchema.parse("api.treestats.net")).toBe(
			"api.treestats.net",
		);
		expect(pluginNetworkDomainSchema.parse("*.fandom.com")).toBe(
			"*.fandom.com",
		);
		expect(pluginNetworkDomainSchema.parse("*")).toBe("*");

		for (const bad of [
			"*.com",
			"*.*.fandom.com",
			"foo.*.com",
			"https://fandom.com",
			"localhost",
			"*.localhost",
			"printer.local",
			"127.0.0.1",
		]) {
			expect(() => pluginNetworkDomainSchema.parse(bad)).toThrow();
		}
	});

	it("backs up corrupt plugins.json before resetting to empty", async () => {
		const base = await mkdtemp(join(tmpdir(), "hb-plugin-corrupt-"));
		tempDirs.push(base);
		const pluginsDir = join(base, "user-plugins");
		await mkdir(pluginsDir, { recursive: true });
		await writeFile(join(pluginsDir, "plugins.json"), "{ not valid json");

		const store = new PluginStore(pluginsDir);
		await store.load();
		expect(store.records).toEqual([]);
		const files = await readdir(pluginsDir);
		expect(files.some((name) => name.startsWith("plugins.json.backup-"))).toBe(
			true,
		);
	});
});
