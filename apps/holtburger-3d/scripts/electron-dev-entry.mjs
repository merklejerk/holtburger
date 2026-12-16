#!/usr/bin/env node
import { spawn, spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { resolve } from "node:path";

import {
	buildEntryPath,
	extractApiCliArguments,
	extractContentArguments,
	developmentContentEnvironment,
	collapseRendererArguments,
	extractElectronLaunchArguments,
	extractVitePortArguments,
	isClientOnlyLaunchArgument,
	isExplorerOnlyLaunchArgument,
	partitionClientLaunchArguments,
	partitionExplorerLaunchArguments,
	requireEntry,
} from "./entry-paths.mjs";
import { resolveVitePort } from "./dev-port.mjs";
import { parseClientLaunchArguments } from "../dist-electron/electron/client-launch.js";
import { DEV_RESTART_EXIT_CODE } from "../dist-electron/src/app/desktop/desktop-restart-contract.js";

const [entryName, ...allArgs] = process.argv.slice(2);
const appRoot = resolve(fileURLToPath(new URL("../", import.meta.url)));
const workspaceRoot = resolve(appRoot, "../..");

function buildHostBinary(releaseBuild, quietStdout = false) {
	const binary = resolve(
		workspaceRoot,
		"target",
		releaseBuild ? "release" : "debug",
		process.platform === "win32"
			? "holtburger-3d-host.exe"
			: "holtburger-3d-host",
	);
	const logBuild = quietStdout ? console.error : console.info;
	logBuild(`Building ${releaseBuild ? "release" : "debug"} host sidecar…`);
	const hostBuild = spawnSync(
		"cargo",
		[
			"build",
			...(releaseBuild ? ["--release"] : []),
			"-p",
			"holtburger-3d-host",
			"--bin",
			"holtburger-3d-host",
		],
		{
			cwd: workspaceRoot,
			stdio: "inherit",
			shell: false,
		},
	);
	if (hostBuild.status !== 0) process.exit(hostBuild.status ?? 1);
	if (!existsSync(binary)) {
		throw new Error(`Cargo did not produce the host sidecar at ${binary}`);
	}
	return binary;
}

// Fast-path `api [instances|guide] [--json]` directly to the native host without starting Vite or Electron.
const devReleaseRequested = allArgs.includes("--release");
const apiCliArgs = extractApiCliArguments(
	allArgs.filter((arg) => arg !== "--release"),
);
if (apiCliArgs !== null) {
	const hostBinary = buildHostBinary(devReleaseRequested, true);
	const run = spawnSync(hostBinary, apiCliArgs, {
		cwd: process.env.INIT_CWD ?? process.cwd(),
		stdio: "inherit",
		shell: false,
	});
	if (run.error) {
		console.error(run.error.message);
		process.exit(1);
	}
	process.exit(run.status ?? (run.signal ? 1 : 0));
}

let rawArgs;
let requestedVitePort;
let electronAppArgs;
let electronSwitches;

let entry;
let entryPath;
try {
	entry = requireEntry(entryName);
	const extracted = extractVitePortArguments(allArgs, {
		allowPortAlias: entryName !== "client",
	});
	requestedVitePort = extracted.vitePort;
	const content = extractContentArguments(
		extracted.args,
		process.env.INIT_CWD ?? process.cwd(),
	);
	rawArgs = content.args;
	const entryArgs = rawArgs.filter((arg) => arg !== "--release");
	const partitioned =
		entryName === "client"
			? partitionClientLaunchArguments(
					entryArgs,
					process.env.INIT_CWD ?? process.cwd(),
				)
			: partitionExplorerLaunchArguments(
					entryArgs,
					process.env.INIT_CWD ?? process.cwd(),
				);
	const electronLaunch = extractElectronLaunchArguments(
		partitioned.rendererArguments,
	);
	electronSwitches = electronLaunch.electronSwitches;
	const rendererArgs = electronLaunch.args;
	for (const arg of rendererArgs) {
		if (entryName === "client" && isExplorerOnlyLaunchArgument(arg)) {
			throw new Error(
				`Explorer-only argument is not valid in client mode: ${arg}`,
			);
		}
		if (entryName === "explorer" && isClientOnlyLaunchArgument(arg)) {
			throw new Error(
				`Client-only argument is not valid in explorer mode: ${arg}`,
			);
		}
	}
	const initialPath =
		entryName === "client" &&
		parseClientLaunchArguments(partitioned.launchArguments).startup === null
			? "launcher/index.html"
			: entry.path;
	entryPath = buildEntryPath(initialPath, rendererArgs);
	electronAppArgs = [
		...(content.noContentSearch ? ["--no-content-search"] : []),
		...(content.clearContent ? ["--clear-content"] : []),
		...(content.contentPath === null ? [] : ["--content", content.contentPath]),
		...content.overlayPaths.flatMap((overlayPath) => [
			"--overlay",
			overlayPath,
		]),
		...partitioned.launchArguments,
		...collapseRendererArguments(rendererArgs),
	];
} catch (error) {
	console.error(error instanceof Error ? error.message : String(error));
	process.exit(1);
}
const release = rawArgs.includes("--release");
const developmentEnvironment = developmentContentEnvironment(
	process.env,
	process.env.INIT_CWD ?? process.cwd(),
	workspaceRoot,
);
const ozonePlatform = process.env.HOLTBURGER_ELECTRON_OZONE_PLATFORM;
if (ozonePlatform !== undefined) {
	if (!new Set(["auto", "wayland", "x11"]).has(ozonePlatform)) {
		throw new Error(`Unsupported Electron ozone platform "${ozonePlatform}".`);
	}
	electronSwitches.push(`--ozone-platform=${ozonePlatform}`);
}
if (process.env.HOLTBURGER_ELECTRON_DISABLE_GPU === "1")
	electronSwitches.push("--disable-gpu");

const hostBinary = buildHostBinary(release);

const viteEntry = resolve(appRoot, "node_modules", "vite", "bin", "vite.js");
if (!existsSync(viteEntry)) {
	throw new Error(
		`Vite entry point is missing at ${viteEntry}; run npm install first.`,
	);
}
const vitePort = await resolveVitePort(requestedVitePort);
console.info(`Using Vite port ${vitePort}`);
const vite = spawn(
	process.execPath,
	[
		viteEntry,
		"--host",
		"127.0.0.1",
		"--port",
		String(vitePort),
		"--strictPort",
	],
	{
		cwd: appRoot,
		env: developmentEnvironment,
		stdio: "inherit",
		shell: false,
	},
);

async function waitForVite() {
	const url = `http://127.0.0.1:${vitePort}/${entryPath}`;
	const deadline = Date.now() + 15_000;
	await Promise.race([
		(async () => {
			while (Date.now() < deadline) {
				try {
					const response = await fetch(url);
					if (response.ok) return;
				} catch {
					// Vite is still starting; the bounded deadline turns a real startup failure into an error.
				}
				await new Promise((resolvePromise) => setTimeout(resolvePromise, 100));
			}
			throw new Error(`Vite did not serve ${url} within 15 seconds`);
		})(),
		new Promise((_, reject) => {
			vite.once("error", reject);
			vite.once("exit", (code, signal) => {
				reject(
					new Error(
						`Vite exited before startup (code=${code ?? "none"}, signal=${signal ?? "none"})`,
					),
				);
			});
		}),
	]);
}

try {
	await waitForVite();
} catch (error) {
	console.error(error instanceof Error ? error.message : String(error));
	vite.kill();
	await waitForExit(vite);
	process.exit(1);
}
if (vite.exitCode !== null || vite.signalCode !== null) {
	throw new Error("Vite exited after its readiness check.");
}

const electronEntry = resolve(appRoot, "node_modules", "electron", "cli.js");
if (!existsSync(electronEntry)) {
	throw new Error(
		`Electron entry point is missing at ${electronEntry}; run npm install first.`,
	);
}
function startElectron() {
	const child = spawn(
		process.execPath,
		[
			electronEntry,
			...electronSwitches,
			".",
			entryName ?? "explorer",
			...electronAppArgs,
			...(release ? ["--release"] : []),
		],
		{
			cwd: appRoot,
			env: {
				...developmentEnvironment,
				HOLTBURGER_ELECTRON_DEV_ORIGIN: `http://127.0.0.1:${vitePort}`,
				HOLTBURGER_HOST_BIN: hostBinary,
				HOLTBURGER_ELECTRON_SUPERVISED: "1",
			},
			stdio: "inherit",
			shell: false,
		},
	);
	child.on("exit", (code, signal) => {
		if (
			lifecycle === "running" &&
			code === DEV_RESTART_EXIT_CODE &&
			signal === null
		) {
			electron = startElectron();
			return;
		}
		void finish(code, signal);
	});
	child.on("error", (error) => {
		console.error(`Electron failed to start: ${error.message}`);
		void finish(1, null);
	});
	return child;
}

const VITE_SHUTDOWN_GRACE_MS = 2_000;
/** Stop requests seal restarts before waiting for either child process to exit. */
let lifecycle = "running";
let electron = startElectron();

function waitForExit(child) {
	if (child.exitCode !== null || child.signalCode !== null) {
		return Promise.resolve();
	}
	return new Promise((resolvePromise) => child.once("close", resolvePromise));
}

async function stopVite() {
	if (vite.exitCode !== null || vite.signalCode !== null) return;
	const exited = waitForExit(vite);
	vite.kill("SIGTERM");
	const forced = await Promise.race([
		exited.then(() => false),
		new Promise((resolvePromise) =>
			setTimeout(() => resolvePromise(true), VITE_SHUTDOWN_GRACE_MS),
		),
	]);
	if (!forced || vite.exitCode !== null || vite.signalCode !== null) return;
	vite.kill("SIGKILL");
	await exited;
}

async function finish(code, signal) {
	if (lifecycle === "cleaning") return;
	lifecycle = "cleaning";
	await stopVite();
	if (signal !== null) process.kill(process.pid, signal);
	else process.exit(code ?? 1);
}

vite.on("exit", (code, signal) => {
	if (lifecycle !== "running") return;
	lifecycle = "stopping";
	console.error(
		`Vite exited while Electron was running (code=${code ?? "none"}, signal=${signal ?? "none"}).`,
	);
	electron.kill("SIGTERM");
});

process.on("SIGINT", () => {
	if (lifecycle !== "running") return;
	lifecycle = "stopping";
	electron.kill("SIGINT");
});

process.on("SIGTERM", () => {
	if (lifecycle !== "running") return;
	lifecycle = "stopping";
	electron.kill("SIGTERM");
});
