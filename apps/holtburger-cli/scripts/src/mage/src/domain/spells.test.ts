import assert from "node:assert/strict";
import test from "node:test";

import { SPELL_SKILL_HEADROOM } from "../constants";
import {
	assessTargetWeakness,
	availableSpells,
	chooseBestSpell,
} from "./spells";
import type { MageData, MageSpellRecord, SkillSnapshot } from "../types";

function makeSpell(overrides: Partial<MageSpellRecord>): MageSpellRecord {
	return {
		spellId: 1,
		school: "war",
		type: "attack",
		difficulty: 100,
		damageType: "fire",
		range: 20,
		targetKind: "other",
		...overrides,
	};
}

test("availableSpells filters by spellbook and skill headroom", () => {
	const skillEffective = 100;
	const castableDifficulty = skillEffective - SPELL_SKILL_HEADROOM;
	const blockedDifficulty = castableDifficulty + 1;

	const data: MageData = {
		spells: {
			fire: makeSpell({ spellId: 100, difficulty: castableDifficulty }),
			cold: makeSpell({
				spellId: 200,
				difficulty: blockedDifficulty,
				damageType: "cold",
			}),
		},
		weaknesses: null,
	};
	const spellbook = new Set([100, 200]);
	const skills = new Map<string, SkillSnapshot>([
		[
			"war",
			{
				skillId: 34,
				effective: skillEffective,
				training: "Specialized",
			},
		],
	]);

	const spells = availableSpells(data, spellbook, skills);

	assert.deepEqual(
		spells.map((spell) => spell.spellId),
		[100],
	);
});

test("chooseBestSpell prefers vulnerability-aligned spells before raw difficulty", () => {
	const spells = [
		makeSpell({ spellId: 100, damageType: "fire" }),
		makeSpell({ spellId: 200, damageType: "cold" }),
	];

	const chosen = chooseBestSpell(
		spells,
		{
			school: "war",
			type: "attack",
			targetKind: "other",
			targetGuid: 222 as Guid,
			selfGuid: 111 as Guid,
			preferredDamageTypes: ["cold"],
		},
		() => 10,
	);

	assert.equal(chosen?.spellId, 200);
});

test("chooseBestSpell skips immune damage types in avoidDamageTypes", () => {
	const spells = [
		makeSpell({ spellId: 100, difficulty: 250, damageType: "fire" }),
		makeSpell({ spellId: 200, difficulty: 150, damageType: "cold" }),
	];

	const chosen = chooseBestSpell(
		spells,
		{
			school: "war",
			type: "attack",
			targetKind: "other",
			targetGuid: 222 as Guid,
			selfGuid: 111 as Guid,
			avoidDamageTypes: ["fire"],
		},
		() => 10,
	);

	assert.equal(chosen?.spellId, 200);
});

test("chooseBestSpell prefers higher difficulty before configured spell ids", () => {
	const spells = [
		makeSpell({ spellId: 100, difficulty: 150, damageType: "fire" }),
		makeSpell({ spellId: 200, difficulty: 175, damageType: "fire" }),
	];

	const chosen = chooseBestSpell(
		spells,
		{
			school: "war",
			type: "attack",
			targetKind: "other",
			targetGuid: 222 as Guid,
			selfGuid: 111 as Guid,
			preferredSpellIds: [100],
		},
		() => 10,
	);

	assert.equal(chosen?.spellId, 200);
});

test("chooseBestSpell falls back to configured spell ids after damage and difficulty tie", () => {
	const spells = [
		makeSpell({ spellId: 100, difficulty: 150, damageType: "fire" }),
		makeSpell({ spellId: 200, difficulty: 150, damageType: "fire" }),
	];

	const chosen = chooseBestSpell(
		spells,
		{
			school: "war",
			type: "attack",
			targetKind: "other",
			targetGuid: 222 as Guid,
			selfGuid: 111 as Guid,
			preferredSpellIds: [100],
		},
		() => 10,
	);

	assert.equal(chosen?.spellId, 100);
});

test("chooseBestSpell does not promote preferred spell ids that fail filters", () => {
	const spells = [
		makeSpell({ spellId: 100, range: 10 }),
		makeSpell({ spellId: 200, range: 30, difficulty: 175, damageType: "cold" }),
	];

	const chosen = chooseBestSpell(
		spells,
		{
			school: "war",
			type: "attack",
			targetKind: "other",
			targetGuid: 222 as Guid,
			selfGuid: 111 as Guid,
			preferredSpellIds: [100],
		},
		() => 20,
	);

	assert.equal(chosen?.spellId, 200);
});

test("chooseBestSpell rejects out-of-range spells", () => {
	const spell = makeSpell({ spellId: 100, range: 15 });

	const chosen = chooseBestSpell(
		[spell],
		{
			school: "war",
			type: "attack",
			targetKind: "other",
			targetGuid: 222 as Guid,
			selfGuid: 111 as Guid,
		},
		() => 20,
	);

	assert.equal(chosen, null);
});

test("assessTargetWeakness ranks tiered WCID profiles, maps electric to lightning, and flags immunities", () => {
	const data: MageData = {
		spells: {},
		weaknesses: {
			schemaVersion: 1,
			profiles: [
				{
					tiers: [["electric", "fire"], ["bludgeon"], ["pierce"]],
					immune: ["cold"],
				},
				{
					tiers: [["bludgeon", "pierce"]],
				},
			],
			types: {
				"1": { name: "Olthoi", magic: 1 },
			},
			wcids: {
				"123": {
					ct: 14,
					magic: 0,
					nether: "immune",
					flags: ["nonProjectileMagicImmune"],
				},
			},
		},
	};

	const known = assessTargetWeakness(data, 123);
	assert.deepEqual(known.preferredDamageTypes, [
		"direct",
		"lightning",
		"fire",
		"bludgeon",
		"pierce",
		"acid",
		"slash",
	]);
	assert.deepEqual(known.immuneDamageTypes, ["cold", "void"]);
	assert.equal(known.nonProjectileMagicImmune, true);

	// Unknown/custom WCID falls back to CreatureType profile
	assert.deepEqual(
		assessTargetWeakness(data, 999999, 1).preferredDamageTypes.slice(0, 3),
		["direct", "bludgeon", "pierce"],
	);
});
