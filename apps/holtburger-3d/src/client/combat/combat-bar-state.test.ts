import { describe, expect, it } from "vitest";
import type { ClientCharacterSettings } from "../settings/settings-contract";
import {
	resolveCombatBarProfile,
	withCombatProfileValue,
} from "./combat-bar-state";

const savedControls: ClientCharacterSettings["combatControls"] = {
	melee: { height: "medium", power: 0.5 },
	missile: { height: "low", accuracy: 0.25 },
};

describe("resolveCombatBarProfile", () => {
	it("returns null outside physical combat stances even when an engagement exists", () => {
		const engaged = {
			desired: {
				target: 7,
				profile: { kind: "melee" as const, height: "high" as const, power: 1 },
			},
		};
		expect(resolveCombatBarProfile("peace", savedControls, engaged)).toBeNull();
		expect(resolveCombatBarProfile("magic", savedControls, engaged)).toBeNull();
		expect(
			resolveCombatBarProfile("unknown", savedControls, engaged),
		).toBeNull();
	});

	it("uses persisted combat controls while idle", () => {
		expect(
			resolveCombatBarProfile("melee", savedControls, { desired: null }),
		).toEqual({
			kind: "melee",
			height: "medium",
			power: 0.5,
		});
		expect(
			resolveCombatBarProfile("missile", savedControls, { desired: null }),
		).toEqual({
			kind: "missile",
			height: "low",
			accuracy: 0.25,
		});
	});

	it("reflects the authoritative engaged melee power and height without altering saved defaults", () => {
		const engagedProfile = {
			kind: "melee" as const,
			height: "high" as const,
			power: 0.9,
		};
		expect(
			resolveCombatBarProfile("melee", savedControls, {
				desired: { target: 42, profile: engagedProfile },
			}),
		).toEqual(engagedProfile);
		expect(savedControls.melee).toEqual({ height: "medium", power: 0.5 });
	});

	it("reflects the authoritative engaged missile accuracy and height", () => {
		const engagedProfile = {
			kind: "missile" as const,
			height: "high" as const,
			accuracy: 0.85,
		};
		expect(
			resolveCombatBarProfile("missile", savedControls, {
				desired: { target: 99, profile: engagedProfile },
			}),
		).toEqual(engagedProfile);
	});

	it("keeps the stance-matching saved controls while a cross-stance engagement is transitioning", () => {
		expect(
			resolveCombatBarProfile("melee", savedControls, {
				desired: {
					target: 99,
					profile: { kind: "missile", height: "high", accuracy: 1 },
				},
			}),
		).toEqual({
			kind: "melee",
			height: "medium",
			power: 0.5,
		});
	});
});

describe("withCombatProfileValue", () => {
	it("updates melee power and missile accuracy while preserving height", () => {
		expect(
			withCombatProfileValue(
				{ kind: "melee", height: "high", power: 0.5 },
				0.75,
			),
		).toEqual({ kind: "melee", height: "high", power: 0.75 });
		expect(
			withCombatProfileValue(
				{ kind: "missile", height: "low", accuracy: 0.25 },
				1,
			),
		).toEqual({ kind: "missile", height: "low", accuracy: 1 });
	});
});
