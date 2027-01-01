import type {
	ClientAttackProfile,
	ClientCombatMode,
	ClientCombatStatus,
} from "../session/host-contract";
import type { ClientCharacterSettings } from "../settings/settings-contract";

/** Five user-facing attack presets, ordered to match number keys 1–5. */
export const COMBAT_BREAKPOINTS = [0, 0.25, 0.5, 0.75, 1] as const;

/** User-facing attack heights ordered from the top HUD band to the bottom. */
export const COMBAT_HEIGHTS = ["high", "medium", "low"] as const;

/** Fixed gauge dimensions shared by new layouts and saved-layout migration. */
export const COMBAT_GAUGE_SIZE = { width: 320, height: 200 } as const;

/** ACE enables Recklessness inclusively for melee power and missile accuracy. */
export const RECKLESSNESS_RANGE = { min: 0.1, max: 0.9 } as const;

/**
 * Resolve the attack profile displayed and edited by the combat gauge for `combatMode`.
 * Prefers the authoritative engaged profile from core when its kind matches `combatMode`
 * so API or external combat commands reflect immediately without overwriting saved
 * character preferences, falling back to `combatControls` while idle.
 */
export function resolveCombatBarProfile(
	combatMode: ClientCombatMode,
	combatControls: ClientCharacterSettings["combatControls"],
	combatStatus: Pick<ClientCombatStatus, "desired">,
): ClientAttackProfile | null {
	if (combatMode !== "melee" && combatMode !== "missile") return null;
	const engagedProfile = combatStatus.desired?.profile;
	if (engagedProfile !== undefined && engagedProfile.kind === combatMode) {
		return engagedProfile;
	}
	return combatMode === "melee"
		? { kind: "melee", ...combatControls.melee }
		: { kind: "missile", ...combatControls.missile };
}

/** Return a copy of `profile` with its mode-specific scalar (`power` or `accuracy`) updated. */
export function withCombatProfileValue(
	profile: ClientAttackProfile,
	value: number,
): ClientAttackProfile {
	return profile.kind === "melee"
		? { ...profile, power: value }
		: { ...profile, accuracy: value };
}
