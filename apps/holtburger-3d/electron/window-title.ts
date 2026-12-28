export type WindowTitleState =
	| { readonly kind: "launcher" }
	| { readonly kind: "explorer" }
	| {
			readonly kind: "client";
			readonly accountName: string | null;
			readonly playerName: string | null;
	  };

export interface WindowTitleOptions {
	readonly releaseHost?: boolean;
}

const LAUNCHER_TITLE = "Holtburger";
const EXPLORER_TITLE = "Holtburger 3D Explorer";
const CLIENT_TITLE = "Holtburger 3D";
const RELEASE_HOST_SUFFIX = " (release host)";

function normalizeSegment(value: string | null | undefined): string | null {
	if (value === null || value === undefined) return null;
	const trimmed = value.trim();
	return trimmed.length > 0 ? trimmed : null;
}

/**
 * Formats the desktop window title for the active app mode, placing player and account
 * identity first so multiple client windows stay distinguishable in truncated taskbars.
 */
export function formatWindowTitle(
	state: WindowTitleState,
	options?: WindowTitleOptions,
): string {
	let title: string;
	switch (state.kind) {
		case "launcher":
			title = LAUNCHER_TITLE;
			break;
		case "explorer":
			title = EXPLORER_TITLE;
			break;
		case "client": {
			const account = normalizeSegment(state.accountName);
			const player = normalizeSegment(state.playerName);
			if (player !== null && account !== null) {
				title = `${player} (${account}) — ${CLIENT_TITLE}`;
			} else if (player !== null) {
				title = `${player} — ${CLIENT_TITLE}`;
			} else if (account !== null) {
				title = `${account} — ${CLIENT_TITLE}`;
			} else {
				title = CLIENT_TITLE;
			}
			break;
		}
	}
	return options?.releaseHost ? `${title}${RELEASE_HOST_SUFFIX}` : title;
}

/**
 * Tracks authoritative account and active character identity for one client attempt
 * so Electron main can keep the OS window title in sync without renderer IPC.
 */
export class ClientWindowTitleTracker {
	readonly #releaseHost: boolean;
	#accountName: string | null;
	#playerGuid: number | null = null;
	#playerName: string | null = null;

	constructor(accountName: string | null, options?: WindowTitleOptions) {
		this.#accountName = normalizeSegment(accountName);
		this.#releaseHost = options?.releaseHost ?? false;
	}

	title(): string {
		return formatWindowTitle(
			{
				kind: "client",
				accountName: this.#accountName,
				playerName: this.#playerName,
			},
			{ releaseHost: this.#releaseHost },
		);
	}

	applyCurrentState(state: {
		readonly characterActive: boolean;
		readonly localPlayerGuid: number | null;
		readonly accountName: string;
		readonly playerName: string | null;
	}): string {
		const nextAccount = normalizeSegment(state.accountName);
		if (nextAccount !== null) this.#accountName = nextAccount;
		this.#playerGuid = state.localPlayerGuid;
		this.#playerName = state.characterActive
			? normalizeSegment(state.playerName)
			: null;
		return this.title();
	}

	clearCharacter(): string {
		this.#playerGuid = null;
		this.#playerName = null;
		return this.title();
	}

	applyLocalPlayerEstablished(playerGuid: number): string {
		if (this.#playerGuid !== playerGuid) {
			this.#playerGuid = playerGuid;
			this.#playerName = null;
		}
		return this.title();
	}

	applyPlayerEntered(playerGuid: number, name: string): string {
		if (this.#playerGuid === null || this.#playerGuid === playerGuid) {
			this.#playerGuid = playerGuid;
			this.#playerName = normalizeSegment(name);
		}
		return this.title();
	}
}
