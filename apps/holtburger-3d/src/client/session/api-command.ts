import { LOCAL_COMMANDS } from "./command-catalog";
import type { ClientApiState, ClientChatMessage } from "./host-contract";

/** Format the one-sentence starter prompt for external AI agents. */
function formatLiveApiAgentPrompt(endpoint: string): string {
	return `My Asheron's Call client (Holtburger) has a local Live API at ${endpoint} (read GET / for the agent guide, no auth).`;
}

export interface ClientApiLocalHudControls {
	/** Clears all active Live API 3D world markers and entity callouts; returns true if any existed. */
	readonly clearOverlays: () => boolean;
	/** Returns whether session-local Live API audio cues are currently muted. */
	readonly isAudioMuted: () => boolean;
	/** Updates session-local Live API audio cue mute state. */
	readonly setAudioMuted: (muted: boolean) => void;
}

const LIVE_API_INACTIVE_ERROR =
	"Live API is not active (run /api on or enable in Settings -> Live API).";

function parseEndpointPort(endpoint: string | null): number | null {
	if (endpoint === null) return null;
	try {
		const parsed = Number(new URL(endpoint).port);
		return Number.isInteger(parsed) && parsed >= 1 && parsed <= 65_535
			? parsed
			: null;
	} catch {
		return null;
	}
}

/** Handle `/api [status|on [port]|off|pause|resume|clear|mute [on|off]|prompt|say MESSAGE]` and `/bot MESSAGE` locally. */
export async function runClientApiCommand(
	message: string,
	readApiState: () => ClientApiState | null,
	setAutomationPaused: (paused: boolean) => Promise<void>,
	sendApiMessage: (text: string) => Promise<void>,
	appendMessage: (message: ClientChatMessage) => void,
	copyText: (text: string) => Promise<void> = (text) =>
		navigator.clipboard.writeText(text),
	hudControls?: ClientApiLocalHudControls,
	setApiEnabled?: (enabled: boolean, port?: number) => Promise<ClientApiState>,
): Promise<boolean> {
	const trimmed = message.trim();
	const botMatch = /^[/@]bot(?:\s+([\s\S]*))?$/i.exec(trimmed);
	const apiMatch =
		botMatch === null ? /^[/@]api(?:\s+([\s\S]*))?$/i.exec(trimmed) : null;
	if (botMatch === null && apiMatch === null) return false;

	const state = readApiState();

	async function dispatchUserMessage(rawText: string, usage: string) {
		const text = rawText.trim();
		if (text === "") {
			appendMessage({ kind: "system", message: `Usage: ${usage}` });
			return;
		}
		if (state === null || !state.active) {
			appendMessage({
				kind: "error",
				message: LIVE_API_INACTIVE_ERROR,
			});
			return;
		}
		await sendApiMessage(text);
		appendMessage({ kind: "system", message: `[API] You: ${text}` });
	}

	if (botMatch !== null) {
		await dispatchUserMessage(botMatch[1] ?? "", LOCAL_COMMANDS.bot.syntax);
		return true;
	}

	const rawArg = (apiMatch?.[1] ?? "").trim();
	const sayMatch = /^say(?:\s+([\s\S]*))?$/i.exec(rawArg);
	if (sayMatch !== null) {
		await dispatchUserMessage(sayMatch[1] ?? "", "/api say <message>");
		return true;
	}

	const onMatch = /^on(?:\s+([\s\S]*))?$/i.exec(rawArg);
	if (onMatch !== null) {
		if (setApiEnabled === undefined) {
			appendMessage({
				kind: "error",
				message: "Live API toggle is unavailable in this session.",
			});
			return true;
		}
		const portArg = (onMatch[1] ?? "").trim();
		let port: number | undefined;
		if (portArg !== "") {
			if (!/^\d+$/.test(portArg)) {
				appendMessage({
					kind: "error",
					message: "Port must be an integer between 1 and 65535.",
				});
				return true;
			}
			const parsed = Number(portArg);
			if (!Number.isInteger(parsed) || parsed < 1 || parsed > 65_535) {
				appendMessage({
					kind: "error",
					message: "Port must be an integer between 1 and 65535.",
				});
				return true;
			}
			port = parsed;
		}
		if (state !== null && state.active) {
			const currentPort = parseEndpointPort(state.endpoint);
			const endpointNote =
				state.endpoint === null ? "" : ` (${state.endpoint})`;
			if (port !== undefined && currentPort !== port) {
				appendMessage({
					kind: "system",
					message: `Live API is already active${endpointNote}. Run /api off first to change ports.`,
				});
			} else {
				appendMessage({
					kind: "system",
					message: `Live API is already active${endpointNote}.`,
				});
			}
			return true;
		}
		try {
			const next = await setApiEnabled(true, port);
			appendMessage({
				kind: "system",
				message:
					next.endpoint === null
						? "Live API started."
						: `Live API listening on ${next.endpoint}.`,
			});
		} catch (error) {
			appendMessage({
				kind: "error",
				message: `Failed to start Live API: ${error instanceof Error ? error.message : String(error)}`,
			});
		}
		return true;
	}

	const subcommand = rawArg.toLowerCase();

	if (subcommand === "off") {
		if (setApiEnabled === undefined) {
			appendMessage({
				kind: "error",
				message: "Live API toggle is unavailable in this session.",
			});
			return true;
		}
		if (state === null || !state.active) {
			appendMessage({
				kind: "system",
				message: "Live API is already inactive.",
			});
			return true;
		}
		try {
			await setApiEnabled(false);
			appendMessage({
				kind: "system",
				message: "Live API stopped.",
			});
		} catch (error) {
			appendMessage({
				kind: "error",
				message: `Failed to stop Live API: ${error instanceof Error ? error.message : String(error)}`,
			});
		}
		return true;
	}

	if (subcommand === "" || subcommand === "status") {
		if (state === null || !state.active) {
			appendMessage({
				kind: "system",
				message:
					"Live API: Inactive (run /api on, enable in Settings -> Live API, or launch with --api).",
			});
			return true;
		}
		const mode = state.paused ? "Paused" : "Active";
		const audioNote = hudControls?.isAudioMuted() ? " · Audio muted" : "";
		const endpoint = state.endpoint === null ? "" : ` (${state.endpoint})`;
		appendMessage({
			kind: "system",
			message: `Live API: ${mode}${audioNote}${endpoint}`,
		});
		return true;
	}

	if (subcommand === "clear") {
		if (state === null || !state.active) {
			appendMessage({
				kind: "error",
				message: LIVE_API_INACTIVE_ERROR,
			});
			return true;
		}
		const removed = hudControls?.clearOverlays() ?? false;
		appendMessage({
			kind: "system",
			message: removed
				? "Cleared Live API overlays."
				: "No active Live API overlays.",
		});
		return true;
	}

	const muteMatch = /^mute(?:\s+(on|off))?$/i.exec(rawArg);
	if (muteMatch !== null) {
		if (state === null || !state.active) {
			appendMessage({
				kind: "error",
				message: LIVE_API_INACTIVE_ERROR,
			});
			return true;
		}
		const currentlyMuted = hudControls?.isAudioMuted() ?? false;
		const arg = muteMatch[1]?.toLowerCase();
		const targetMuted =
			arg === "on" ? true : arg === "off" ? false : !currentlyMuted;
		if (currentlyMuted === targetMuted && arg !== undefined) {
			appendMessage({
				kind: "system",
				message: targetMuted
					? "Live API audio cues are already muted."
					: "Live API audio cues are already unmuted.",
			});
			return true;
		}
		hudControls?.setAudioMuted(targetMuted);
		appendMessage({
			kind: "system",
			message: targetMuted
				? "Live API audio cues muted for this session."
				: "Live API audio cues unmuted.",
		});
		return true;
	}

	if (subcommand === "prompt") {
		if (state === null || !state.active || state.endpoint === null) {
			appendMessage({
				kind: "error",
				message: LIVE_API_INACTIVE_ERROR,
			});
			return true;
		}
		const prompt = formatLiveApiAgentPrompt(state.endpoint);
		try {
			await copyText(prompt);
			appendMessage({
				kind: "system",
				message: "Copied Live API agent prompt to clipboard.",
			});
		} catch {
			appendMessage({ kind: "system", message: prompt });
		}
		return true;
	}

	if (subcommand === "pause" || subcommand === "resume") {
		const targetPaused = subcommand === "pause";
		if (state === null || !state.active) {
			appendMessage({
				kind: "error",
				message: LIVE_API_INACTIVE_ERROR,
			});
			return true;
		}
		if (state.paused === targetPaused) {
			appendMessage({
				kind: "system",
				message: targetPaused
					? "Live API automation is already paused."
					: "Live API automation is already active.",
			});
			return true;
		}
		await setAutomationPaused(targetPaused);
		appendMessage({
			kind: "system",
			message: targetPaused
				? "Live API automation paused."
				: "Live API automation resumed.",
		});
		return true;
	}

	appendMessage({
		kind: "system",
		message: `Usage: ${LOCAL_COMMANDS.api.syntax}`,
	});
	return true;
}
