import type { PluginsSnapshot } from "../../app/plugins/plugin-manifest-contract";
import { formatPluginActionError } from "../../app/plugins/plugins-transport";
import {
	CLIENT_COMMANDS,
	type ClientCommandDefinition,
} from "../session/command-catalog";
import type { ClientChatMessage } from "../session/host-contract";

/** Resolved slash command registered by a currently running plugin. */
export interface ResolvedPluginCommand {
	/** Effective invocation name without leading slash (namespaced if colliding). */
	readonly invocation: string;
	/** Original command name declared in `manifest.json` (sent to the plugin Worker). */
	readonly declaredName: string;
	readonly pluginId: string;
	readonly pluginName: string;
	readonly syntax: string;
	readonly description: string;
	/** True when this command was namespaced to avoid shadowing a native or sibling command. */
	readonly namespaced: boolean;
}

const NATIVE_INVOCATIONS = new Set<string>(
	CLIENT_COMMANDS.flatMap((cmd) =>
		cmd.invocations.map((name) => name.toLowerCase()),
	),
);

/**
 * Resolves all slash commands declared by currently running plugins.
 *
 * Native commands always win: any plugin command colliding with a native command or with another
 * running plugin's command is deterministically namespaced as `<pluginId>:<name>`.
 */
export function resolvePluginCommands(
	snapshot: PluginsSnapshot | null,
): readonly ResolvedPluginCommand[] {
	if (snapshot === null) return [];
	const running = snapshot.plugins
		.filter(
			(
				plugin,
			): plugin is typeof plugin & {
				readonly manifest: NonNullable<typeof plugin.manifest>;
			} => plugin.status === "running" && plugin.manifest !== null,
		)
		.sort((a, b) => a.id.localeCompare(b.id));

	const nameCounts = new Map<string, number>();
	for (const plugin of running) {
		for (const cmd of plugin.manifest.commands) {
			const lower = cmd.name.trim().toLowerCase();
			if (lower.length === 0) continue;
			nameCounts.set(lower, (nameCounts.get(lower) ?? 0) + 1);
		}
	}

	const resolved: ResolvedPluginCommand[] = [];
	const seenInvocations = new Set<string>();
	for (const plugin of running) {
		for (const cmd of plugin.manifest.commands) {
			const declaredName = cmd.name.trim().toLowerCase();
			if (declaredName.length === 0) continue;
			const collidesNative = NATIVE_INVOCATIONS.has(declaredName);
			const collidesPlugin = (nameCounts.get(declaredName) ?? 0) > 1;
			const namespaced = collidesNative || collidesPlugin;
			const invocation = namespaced
				? `${plugin.id.toLowerCase()}:${declaredName}`
				: declaredName;
			if (seenInvocations.has(invocation)) continue;
			seenInvocations.add(invocation);

			const rawSyntax = cmd.syntax?.trim();
			const syntax =
				namespaced || rawSyntax === undefined || rawSyntax.length === 0
					? `/${invocation}`
					: rawSyntax.startsWith("/") || rawSyntax.startsWith("@")
						? rawSyntax
						: `/${rawSyntax}`;
			resolved.push({
				invocation,
				declaredName,
				pluginId: plugin.id,
				pluginName: plugin.manifest.name,
				syntax,
				description:
					cmd.description ??
					`Command provided by plugin ${plugin.manifest.name}.`,
				namespaced,
			});
		}
	}
	return resolved;
}

/** Converts resolved plugin commands into `ClientCommandDefinition` entries for completion & `/help`. */
export function pluginCommandDefinitions(
	snapshot: PluginsSnapshot | null,
): readonly ClientCommandDefinition[] {
	return resolvePluginCommands(snapshot).map((cmd) => ({
		invocations: [cmd.invocation],
		syntax: cmd.syntax,
		description: cmd.namespaced
			? `${cmd.description} (${cmd.pluginName}, namespaced due to collision)`
			: `${cmd.description} (${cmd.pluginName})`,
		details: [
			`Provided by plugin ${cmd.pluginName} (${cmd.pluginId}).`,
			...(cmd.namespaced
				? [
						`Namespaced as /${cmd.invocation} to avoid colliding with another command.`,
					]
				: []),
		],
	}));
}

export interface PluginCommandDeps {
	readonly readSnapshot: () => PluginsSnapshot | null;
	readonly reloadPlugin: (pluginId: string) => Promise<void>;
	readonly dispatchAction: (
		pluginId: string,
		actionId: string,
	) => Promise<void>;
	readonly dispatchSlashCommand: (
		pluginId: string,
		command: string,
		args: string,
	) => Promise<void>;
	readonly appendChat: (message: ClientChatMessage) => void;
}

/**
 * Executes built-in `/plugin ...` management commands or any active plugin-declared slash command.
 * Returns `true` when handled locally, `false` to let the message fall through to the server.
 */
export async function runClientPluginCommand(
	rawMessage: string,
	deps: PluginCommandDeps,
): Promise<boolean> {
	const trimmed = rawMessage.trim();
	const match = /^[/@](\S+)(?:\s+(.*))?$/is.exec(trimmed);
	if (match === null) return false;

	const head = match[1].toLowerCase();
	const rest = (match[2] ?? "").trim();

	if (head === "plugin") {
		const parts = rest.length === 0 ? [] : rest.split(/\s+/);
		const sub = (parts[0] ?? "list").toLowerCase();
		const snapshot = deps.readSnapshot();

		if (sub === "list") {
			if (snapshot === null || snapshot.plugins.length === 0) {
				deps.appendChat({
					kind: "system",
					message: "No plugins are currently installed.",
				});
				return true;
			}
			const summary = snapshot.plugins
				.map(
					(p) =>
						`${p.id} (${p.status}${p.origin.kind === "dev-folder" ? ", dev" : ""})`,
				)
				.join(", ");
			deps.appendChat({
				kind: "system",
				message: `Installed plugins (${snapshot.plugins.length}): ${summary}`,
			});
			return true;
		}

		if (sub === "reload") {
			const pluginId = parts[1];
			if (!pluginId) {
				deps.appendChat({
					kind: "error",
					message: "Usage: /plugin reload <pluginId>",
				});
				return true;
			}
			try {
				await deps.reloadPlugin(pluginId);
				deps.appendChat({
					kind: "system",
					message: `Reloaded plugin '${pluginId}'.`,
				});
			} catch (error: unknown) {
				deps.appendChat({
					kind: "error",
					message: formatPluginActionError(error),
				});
			}
			return true;
		}

		if (sub === "action") {
			const pluginId = parts[1];
			const actionId = parts[2];
			if (!pluginId || !actionId) {
				deps.appendChat({
					kind: "error",
					message: "Usage: /plugin action <pluginId> <actionId>",
				});
				return true;
			}
			try {
				await deps.dispatchAction(pluginId, actionId);
			} catch (error: unknown) {
				deps.appendChat({
					kind: "error",
					message: formatPluginActionError(error),
				});
			}
			return true;
		}

		deps.appendChat({
			kind: "error",
			message:
				"Unknown /plugin subcommand. Usage: /plugin [list|reload <id>|action <pluginId> <actionId>]",
		});
		return true;
	}

	const commands = resolvePluginCommands(deps.readSnapshot());
	const direct = commands.find((cmd) => cmd.invocation === head);
	if (direct === undefined) return false;
	try {
		await deps.dispatchSlashCommand(direct.pluginId, direct.declaredName, rest);
	} catch (error: unknown) {
		deps.appendChat({
			kind: "error",
			message: formatPluginActionError(error),
		});
	}
	return true;
}
