import { spawn } from "node:child_process";
import { once } from "node:events";
import { resolve } from "node:path";
import electron from "electron";

const appRoot = resolve(import.meta.dirname, "..");
const child = spawn(
	electron,
	[resolve(appRoot, "dist-electron/electron/plugins/sandbox-probe.js")],
	{ cwd: appRoot, stdio: "inherit" },
);

const timeout = setTimeout(() => {
	console.error("Plugin sandbox probe timed out");
	child.kill();
}, 30_000);

try {
	const [code] = await once(child, "close");
	if (code !== 0) {
		throw new Error(`Plugin sandbox Electron probe exited with code ${code}`);
	}
} finally {
	clearTimeout(timeout);
}
