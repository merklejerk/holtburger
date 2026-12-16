export interface EntryPath {
	readonly path: string;
	readonly title: string;
}

/** Detect the one-shot Live API discovery subcommand (`api [instances|guide] [--json]`). */
export function extractApiCliArguments(
	args: readonly string[],
): string[] | null;

/** Select the client unless the caller explicitly supplies an entry name. */
export function extractEntryArguments(args: readonly string[]): {
	readonly name: "client" | "explorer";
	readonly args: readonly string[];
};

export function extractContentArguments(
	args: readonly string[],
	invocationDirectory: string,
): {
	contentPath: string | null;
	/** Optional ordered local overlay `.hba` paths supplied via `--overlay`. */
	overlayPaths: string[];
	/** Suppress default discovery for this desktop launch. */
	noContentSearch: boolean;
	/** Forget the saved location before desktop startup. */
	clearContent: boolean;
	args: string[];
};

export function buildEntryPath(
	basePath: string,
	args: readonly string[],
): string;
export function collapseRendererArguments(args: readonly string[]): string[];
/** Consume shell flags and translate the effective debug query after client arguments are partitioned. */
export function extractElectronLaunchArguments(args: readonly string[]): {
	args: string[];
	electronSwitches: string[];
};
export type ClientLaunchArgumentName =
	| "server"
	| "host"
	| "port"
	| "account"
	| "password"
	| "melee-max-chase-distance"
	| "launcher-view"
	| "api"
	| "api-port"
	| "ignore-config"
	| "ignore-world-map-cache"
	| "settings-file"
	| "no-launcher"
	| "no-updates";
export type ExplorerLaunchArgumentName =
	| "ignore-config"
	| "ignore-world-map-cache"
	| "settings-file"
	| "no-launcher"
	| "no-updates"
	| "weenie-catalog"
	| "location";
export function parseClientLaunchArgument(argument: string): {
	readonly name: ClientLaunchArgumentName;
	readonly value: string | undefined;
} | null;
export function parseExplorerLaunchArgument(argument: string): {
	readonly name: ExplorerLaunchArgumentName;
	readonly value: string | undefined;
} | null;
export function isClientOnlyLaunchArgument(argument: string): boolean;
export function isExplorerOnlyLaunchArgument(argument: string): boolean;
export function partitionClientLaunchArguments(
	args: readonly string[],
	settingsDirectory?: string,
): {
	launchArguments: string[];
	rendererArguments: string[];
};
export function partitionExplorerLaunchArguments(
	args: readonly string[],
	baseDirectory?: string,
): {
	launchArguments: string[];
	rendererArguments: string[];
};
export function stripClientLaunchArguments(args: readonly string[]): string[];
export function extractVitePortArguments(
	args: readonly string[],
	options?: { readonly allowPortAlias?: boolean },
): { args: string[]; vitePort?: string };
export function requireEntry(value: string | undefined): EntryPath;

/** Resolve a default only when automatic discovery is actually needed. */
export function defaultContentRoot(
	configured: string | undefined,
	invocationDirectory: string,
	installedRoot: string,
): string;

/** Inject an absolute development default while preserving caller environment overrides. */
export function developmentContentEnvironment(
	environment: Readonly<Record<string, string | undefined>>,
	invocationDirectory: string,
	workspace: string,
): Record<string, string | undefined>;
