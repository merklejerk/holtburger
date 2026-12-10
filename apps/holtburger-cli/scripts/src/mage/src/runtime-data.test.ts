import assert from "node:assert/strict";
import test from "node:test";

import {
	CREATURE_WEAKNESSES_FILENAME,
	buildSpellsFromLiveCatalog,
	filterMageDataSpells,
	loadMageDataWithStatus,
	normalizeCreatureWeaknesses,
} from "./runtime-data";

function sampleSpell(
	overrides: Partial<SpellDefinitionView>,
): SpellDefinitionView {
	return {
		id: 1,
		name: "Sample Spell",
		description: "Sample spell description.",
		school: "WarMagic",
		iconId: 0,
		category: 121,
		bitfield: 0,
		isBeneficial: false,
		castingRoute: "selected-target",
		baseMana: 10,
		baseRangeConstant: 20,
		baseRangeMod: 0.05,
		power: 100,
		components: [],
		duration: null,
		...overrides,
	};
}

test("buildSpellsFromLiveCatalog classifies war, life, and void spells from HB.spells()", () => {
	const spells = buildSpellsFromLiveCatalog([
		sampleSpell({
			id: 27,
			name: "Flame Bolt I",
			school: "WarMagic",
			category: 121,
			power: 50,
			baseRangeConstant: 25,
			baseRangeMod: 0.1,
		}),
		sampleSpell({
			id: 1173,
			name: "Heal Other I",
			school: "LifeMagic",
			category: 79,
			power: 50,
			isBeneficial: true,
			baseRangeConstant: 15,
			baseRangeMod: 0,
		}),
		sampleSpell({
			id: 1185,
			name: "Revitalize Self I",
			school: "LifeMagic",
			category: 81,
			bitfield: 0x8,
			castingRoute: "self-target",
			power: 25,
			isBeneficial: true,
		}),
		sampleSpell({
			id: 1230,
			name: "Stamina to Mana Self I",
			description: "Transfers stamina to his/her mana.",
			school: "LifeMagic",
			category: 89,
			bitfield: 0x8,
			castingRoute: "self-target",
			power: 50,
		}),
		sampleSpell({
			id: 5000,
			name: "Nether Bolt I",
			school: "VoidMagic",
			category: 640,
			power: 100,
			baseRangeConstant: 30,
			baseRangeMod: 0,
		}),
		sampleSpell({
			id: 9999,
			name: "Strength Self I",
			school: "CreatureEnchantment",
			category: 1,
		}),
	]);

	assert.deepEqual(spells["flame-bolt-i"], {
		name: "Flame Bolt I",
		spellId: 27,
		school: "war",
		type: "attack",
		difficulty: 50,
		damageType: "fire",
		range: 30,
		targetKind: "other",
	});
	assert.deepEqual(spells["heal-other-i"], {
		name: "Heal Other I",
		spellId: 1173,
		school: "life",
		type: "heal",
		difficulty: 50,
		damageType: null,
		range: 15,
		targetKind: "other",
	});
	assert.deepEqual(spells["revitalize-self-i"], {
		name: "Revitalize Self I",
		spellId: 1185,
		school: "life",
		type: "revitalize",
		difficulty: 25,
		damageType: null,
		range: null,
		targetKind: "self",
	});
	assert.equal(spells["stamina-to-mana-self-i"]?.type, "stamina-to-mana");
	assert.equal(spells["nether-bolt-i"]?.damageType, "void");
	assert.equal(spells["strength-self-i"], undefined);
});

test("normalizeCreatureWeaknesses validates schemaVersion, profile indices, and flags", () => {
	const valid = normalizeCreatureWeaknesses({
		schemaVersion: 1,
		profiles: [{ tiers: [["fire", "slash"], ["bludgeon"]], immune: ["cold"] }],
		types: { "14": { name: "Undead", magic: 0 } },
		wcids: {
			"204": {
				ct: 14,
				magic: 0,
				nether: "resist",
				flags: ["nonProjectileMagicImmune"],
			},
		},
	});
	assert.equal(valid?.wcids["204"]?.ct, 14);
	assert.equal(valid?.wcids["204"]?.nether, "resist");

	// Out-of-bounds profile index rejected
	assert.equal(
		normalizeCreatureWeaknesses({
			schemaVersion: 1,
			profiles: [{ tiers: [["fire"]] }],
			types: {},
			wcids: { "204": { magic: 5 } },
		}),
		null,
	);

	// Unsupported schemaVersion rejected
	assert.equal(
		normalizeCreatureWeaknesses({
			schemaVersion: 2,
			profiles: [],
			types: {},
			wcids: {},
		}),
		null,
	);
});

test("loadMageDataWithStatus loads spells from HB.spells() and weaknesses from HB.loadData()", () => {
	const testGlobal = globalThis as typeof globalThis & {
		HB: {
			spells: () => SpellDefinitionView[];
			loadData: (filename?: string) => unknown;
		};
	};
	let requestedFilename: string | undefined;
	testGlobal.HB = {
		spells: () => [sampleSpell({ id: 27, name: "Flame Bolt I" })],
		loadData: (filename) => {
			requestedFilename = filename;
			return {
				schemaVersion: 1,
				profiles: [{ tiers: [["fire"]] }],
				types: { "14": { name: "Undead", magic: 0 } },
				wcids: { "204": { ct: 14, magic: 0 } },
			};
		},
	};

	const status = loadMageDataWithStatus();
	assert.equal(requestedFilename, CREATURE_WEAKNESSES_FILENAME);
	assert.equal(status.spellCount, 1);
	assert.equal(status.hasWeaknesses, true);
	assert.equal(status.data?.weaknesses?.wcids["204"]?.magic, 0);
});

test("filterMageDataSpells removes banned spell ids from the live spell map", () => {
	const spells = buildSpellsFromLiveCatalog([
		sampleSpell({ id: 100, name: "Fire Bolt" }),
		sampleSpell({
			id: 200,
			name: "Heal Self",
			school: "LifeMagic",
			category: 81,
			castingRoute: "self-target",
		}),
	]);

	const filtered = filterMageDataSpells({ spells, weaknesses: null }, [200]);
	assert.deepEqual(Object.keys(filtered?.spells ?? {}), ["fire-bolt"]);
});
