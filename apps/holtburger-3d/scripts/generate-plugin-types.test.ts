import { execFile } from "node:child_process";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { describe, expect, it } from "vitest";
import { DEFAULT_HOST_LIVE_API_VERSION } from "../electron/plugins/manager";
import { validateAndEncodePluginSvgIcon } from "../electron/plugins/store";
import { buildPluginWorkerSource } from "../electron/plugins/worker-bootstrap";
import {
	HOST_PLUGIN_API,
	pluginManifestSchema,
} from "../src/app/plugins/plugin-manifest-contract";
import {
	fnv1a64Hex,
	PLUGIN_UI_SCHEMA_HASH,
} from "../src/app/plugins/plugin-ui-contract";
import { generatePluginTypesSource } from "./generate-plugin-types";

const execFileAsync = promisify(execFile);
const APP_ROOT = fileURLToPath(new URL("..", import.meta.url));
const SAMPLES_DIR = join(APP_ROOT, "examples", "plugins");
const TSC_BIN = join(APP_ROOT, "node_modules", ".bin", "tsc");

async function discoverSampleNames(): Promise<string[]> {
	const entries = await readdir(SAMPLES_DIR, { withFileTypes: true });
	return entries
		.filter((entry) => entry.isDirectory())
		.map((entry) => entry.name)
		.sort();
}

describe("plugin authoring contract and dev samples", () => {
	it("validates all committed dev sample plugins and their wrapped worker sources", async () => {
		const openApiRaw = JSON.parse(
			await readFile(
				join(
					APP_ROOT,
					"..",
					"..",
					"crates",
					"holtburger-live-api",
					"openapi.json",
				),
				"utf8",
			),
		) as { info?: { version?: unknown } };
		const liveApiVersion = openApiRaw.info?.version;
		expect(typeof liveApiVersion).toBe("string");
		expect(DEFAULT_HOST_LIVE_API_VERSION).toBe(liveApiVersion);

		const samples = await discoverSampleNames();
		expect(samples.length).toBeGreaterThanOrEqual(4);
		for (const sample of samples) {
			const dir = join(SAMPLES_DIR, sample);
			const manifestRaw = JSON.parse(
				await readFile(join(dir, "manifest.json"), "utf8"),
			) as unknown;
			const manifest = pluginManifestSchema.parse(manifestRaw);
			expect(manifest.id).toBe(`org.holtburger.${sample}`);
			expect(manifest.pluginApi).toBe(HOST_PLUGIN_API);
			expect(manifest.liveApi).toBe(`^${liveApiVersion}`);
			expect(manifest.icon).toBe("icon.svg");
			const svgRaw = await readFile(join(dir, manifest.icon!), "utf8");
			expect(
				validateAndEncodePluginSvgIcon(svgRaw).startsWith(
					"data:image/svg+xml;base64,",
				),
			).toBe(true);

			const source = await readFile(join(dir, manifest.entry), "utf8");
			const wrapped = buildPluginWorkerSource(source, {
				pluginId: manifest.id,
				pluginVersion: manifest.version,
				pluginApi: HOST_PLUGIN_API,
				liveApi: "3.0.0",
				liveApiSchemaHash: null,
				pluginUiSchemaHash: PLUGIN_UI_SCHEMA_HASH,
			});
			// Parse-only check verifying JS syntax of both sample and bootstrap wrapper.
			expect(() => new Function(wrapped)).not.toThrow();
		}
	});

	it("type-checks all committed JS dev sample plugins and a TSX smoke plugin against holtburger-plugin.d.ts", async () => {
		const [dts, samples] = await Promise.all([
			generatePluginTypesSource(),
			discoverSampleNames(),
		]);

		const sampleChecks = samples.map(async (sample) => {
			const source = await readFile(
				join(SAMPLES_DIR, sample, "plugin.js"),
				"utf8",
			);
			const dir = await mkdtemp(join(tmpdir(), `hb-sample-check-${sample}-`));
			try {
				await writeFile(join(dir, "holtburger-plugin.d.ts"), dts, "utf8");
				await writeFile(join(dir, "plugin.js"), source, "utf8");
				await writeFile(
					join(dir, "tsconfig.json"),
					JSON.stringify(
						{
							compilerOptions: {
								target: "ES2022",
								lib: ["ES2022"],
								allowJs: true,
								checkJs: true,
								strict: false,
								noEmit: true,
							},
							include: ["holtburger-plugin.d.ts", "plugin.js"],
						},
						null,
						2,
					),
					"utf8",
				);
				try {
					await execFileAsync(TSC_BIN, ["-p", join(dir, "tsconfig.json")], {
						cwd: dir,
					});
				} catch (err) {
					const e = err as { stdout?: string; stderr?: string };
					throw new Error(
						`Sample plugin '${sample}' failed type-check against holtburger-plugin.d.ts:\n${e.stdout ?? ""}\n${e.stderr ?? ""}`,
						{ cause: err },
					);
				}
			} finally {
				await rm(dir, { recursive: true, force: true });
			}
		});

		const tsxCheck = (async () => {
			const dir = await mkdtemp(join(tmpdir(), "hb-plugin-tsx-test-"));
			try {
				await writeFile(join(dir, "holtburger-plugin.d.ts"), dts, "utf8");
				await writeFile(
					join(dir, "tsconfig.json"),
					JSON.stringify(
						{
							compilerOptions: {
								target: "ES2022",
								lib: ["ES2022"],
								jsx: "react",
								jsxFactory: "h3d.h",
								strict: true,
								noEmit: true,
								skipLibCheck: false,
							},
							include: ["holtburger-plugin.d.ts", "plugin.tsx"],
						},
						null,
						2,
					),
					"utf8",
				);
				await writeFile(
					join(dir, "plugin.tsx"),
					`const manifestCheck: PluginManifest = {
	id: "com.example.tsx-smoke",
	name: "TSX Smoke",
	version: "1.0.0",
	icons: { portal: "icons/portal.svg" },
	pluginApi: ${HOST_PLUGIN_API},
	liveApi: "^3.0.0",
	primary: { kind: "surface", surfaceId: "main" },
};
void manifestCheck;

function render(count: number): void {
	h3d.ui.setSurface({
		surfaceId: "main",
		mode: "window",
		title: "TSX Smoke",
		defaultVisible: true,
		tree: (
			<col gap="sm">
				<row gap="xs" justify="between">
					<text text={\`Count: \${count}\`} bold />
					<badge text="OK" tone="success" />
				</row>
				<progress value={count} max={10} />
				<countdown endsAtMs={Date.now() + 5000} />
				<ac-icon iconId={0x06001100} size={24} />
				<button label="Click" variant="primary" onClick="inc" />
				<button icon={{ kind: "builtin", name: "reset" }} title="Reset" onClick="reset" />
				<button icon={{ kind: "custom", name: "portal" }} title="Portal" onClick="portal" />
				<button icon={{ kind: "dat", iconId: 0x06001100 }} label="Cast" onClick="cast" />
				<item-drop-slot onDrop="drop-item" placeholder="Drop item" />
			</col>
		),
	});
}

h3d.onChatFilter({ channels: ["system"] }, (line) =>
	line.text.includes("spam") ? "eat" : "pass",
);
h3d.onEvent(["chat", "combat"], (env) => {
	if (env.event.kind === "chat") {
		h3d.log(h3d.host.pluginId, env.event.message, env.event.chatTypeId);
	}
});
render(1);
`,
					"utf8",
				);
				try {
					await execFileAsync(TSC_BIN, ["-p", join(dir, "tsconfig.json")], {
						cwd: dir,
					});
				} catch (err) {
					const e = err as { stdout?: string; stderr?: string };
					throw new Error(`tsc failed:\n${e.stdout ?? ""}\n${e.stderr ?? ""}`, {
						cause: err,
					});
				}
			} finally {
				await rm(dir, { recursive: true, force: true });
			}
		})();

		await Promise.all([...sampleChecks, tsxCheck]);

		// Verify liveApiSchemaHash in holtburger-plugin.d.ts uses 64-bit FNV-1a over OpenAPI bytes
		// (matching Rust's holtburger_live_api::openapi_schema_hash).
		const openApiRaw = await readFile(
			join(
				APP_ROOT,
				"..",
				"..",
				"crates",
				"holtburger-live-api",
				"openapi.json",
			),
			"utf8",
		);
		const expectedLiveApiHash = fnv1a64Hex(openApiRaw.replaceAll("\r\n", "\n"));
		expect(dts).toContain(`liveApiSchemaHash:   ${expectedLiveApiHash}`);
		expect(dts).toContain(`pluginUiSchemaHash:  ${PLUGIN_UI_SCHEMA_HASH}`);
	});
});
