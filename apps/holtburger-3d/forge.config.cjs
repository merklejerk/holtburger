const { rename } = require("node:fs/promises");
const { execFileSync } = require("node:child_process");
const { join, relative, resolve, sep } = require("node:path");
const electronChecksums = require("electron/checksums.json");

const hostBinary =
	process.platform === "win32"
		? "holtburger-3d-host.exe"
		: "holtburger-3d-host";
// Release CI supplies the already-built target binary; ordinary local packaging builds natively.
const hostPath = process.env.HOLTBURGER_PACKAGE_HOST
	? resolve(process.env.HOLTBURGER_PACKAGE_HOST)
	: resolve(__dirname, "../../target/release", hostBinary);
// Release CI supplies the staged Explorer catalog; ordinary local packaging uses local/content/weenies.hwc.
const weenieCatalogPath = process.env.HOLTBURGER_PACKAGE_WEENIE_CATALOG
	? resolve(process.env.HOLTBURGER_PACKAGE_WEENIE_CATALOG)
	: resolve(__dirname, "../../local/content/weenies.hwc");
const packagedDirectoryRoots = new Set([
	"dist",
	"dist-electron",
	"node_modules",
]);

/** Keep the packaged application to executable output and runtime dependencies. */
function ignoreApplicationSource(path) {
	const relativePath = relative(__dirname, path);
	// Forge currently supplies app-relative slash-prefixed paths despite Packager's absolute-path type.
	const applicationPath = relativePath.startsWith(`..${sep}`)
		? path.replace(/^[/\\]+/, "")
		: relativePath;
	if (applicationPath === "" || applicationPath === "package.json")
		return false;
	const [root, dependencyName] = applicationPath.split(/[/\\]/);
	if (
		root === "node_modules" &&
		[
			".bin",
			".cache",
			".ignored",
			".pnpm",
			".tmp",
			".vite",
			"electron",
		].includes(dependencyName)
	) {
		return true;
	}
	return !packagedDirectoryRoots.has(root);
}

module.exports = {
	hooks: {
		async postPackage(_config, { platform, outputPaths }) {
			if (platform === "darwin") {
				const { sealMacPackage } = await import("./scripts/mac-package.mjs");
				for (const outputPath of outputPaths)
					await sealMacPackage(outputPath, hostPath);
				return;
			}
			if (platform !== "win32") return;
			for (const outputPath of outputPaths)
				execFileSync(
					"python",
					[
						join(__dirname, "scripts/windows_gpu_hints.py"),
						"patch",
						join(outputPath, "holtburger-3d.exe"),
					],
					{ stdio: "inherit" },
				);
		},
		async packageAfterExtract(_config, buildPath, _version, platform) {
			if (platform !== "darwin") return;
			// Keep Electron notices inside the app bundle for package and installer inspection.
			const resources = join(buildPath, "Electron.app/Contents/Resources");
			for (const notice of ["LICENSE", "LICENSES.chromium.html"])
				await rename(join(buildPath, notice), join(resources, notice));
		},
	},
	packagerConfig: {
		appBundleId: "io.github.merklejerk.holtburger-3d",
		asar: true,
		download: {
			// Validate cached Electron archives against the installed package's bundled
			// checksums so packaging does not fetch SHASUMS256.txt from GitHub Releases.
			checksums: electronChecksums,
			...(process.env.electron_config_cache
				? { cacheRoot: process.env.electron_config_cache }
				: {}),
		},
		icon: resolve(__dirname, "../../assets/branding/icon"),
		extendInfo: { CFBundleIconFile: "holtburger.icns" },
		extraResource: [
			hostPath,
			weenieCatalogPath,
			resolve(__dirname, "../../LICENSE.md"),
			resolve(__dirname, "../../assets/branding/icon.png"),
		],
		ignore: ignoreApplicationSource,
	},
};
