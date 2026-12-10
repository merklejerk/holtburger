import type {
	ArtifactDamageElement,
	CombatFlag,
	CreatureDamageProfile,
	CreatureTypeFallback,
	CreatureWeaknessesData,
	CreatureWcidEntry,
	MageDamageType,
	MageData,
	MageSpellRecord,
	MageSpellSchool,
	MageSpellType,
	MageTargetKind,
	NetherAffinity,
} from "./types";

export const CREATURE_WEAKNESSES_FILENAME = "creature-weaknesses.json";
export const CREATURE_WEAKNESSES_SCHEMA_VERSION = 1;

const SELF_TARGETED_FLAG = 0x8;
const MAX_SPELL_RANGE_OUTDOORS = 75.0;

const HEAL_CATEGORY_IDS = new Set([79]);
const REVITALIZE_CATEGORY_IDS = new Set([81]);
const RESOURCE_TRANSFER_CATEGORY_IDS = new Set([87, 88, 89, 90, 91, 92]);

const ATTACK_CATEGORY_DAMAGE_TYPES = new Map<number, MageDamageType>([
	[117, "acid"],
	[118, "bludgeon"],
	[119, "cold"],
	[120, "lightning"],
	[121, "fire"],
	[122, "pierce"],
	[123, "slash"],
	[640, "void"],
]);

const VULN_CATEGORY_DAMAGE_TYPES = new Map<number, MageDamageType>([
	[102, "acid"],
	[104, "bludgeon"],
	[106, "cold"],
	[108, "lightning"],
	[110, "fire"],
	[112, "pierce"],
	[114, "slash"],
	[286, "acid"],
	[288, "fire"],
	[290, "cold"],
	[292, "lightning"],
	[402, "bludgeon"],
	[404, "slash"],
	[406, "pierce"],
]);

const VALID_ELEMENTS = new Set<string>([
	"acid",
	"bludgeon",
	"cold",
	"electric",
	"fire",
	"pierce",
	"slash",
]);

const VALID_NETHER = new Set<string>(["weak", "resist", "immune"]);
const VALID_FLAGS = new Set<string>([
	"ignoreMagicArmor",
	"ignoreMagicResist",
	"nonProjectileMagicImmune",
]);

type ResourceTransferSource = "health" | "mana" | "stamina";

export type MageDataLoadStatus = {
	data: MageData | null;
	spellCount: number;
	hasWeaknesses: boolean;
};

export function loadMageDataWithStatus(): MageDataLoadStatus {
	let rawSpells: SpellDefinitionView[];
	try {
		rawSpells = HB.spells();
	} catch {
		rawSpells = [];
	}
	const spells = buildSpellsFromLiveCatalog(rawSpells);
	const rawWeaknesses = HB.loadData(CREATURE_WEAKNESSES_FILENAME);
	const weaknesses = normalizeCreatureWeaknesses(rawWeaknesses);
	const spellCount = Object.keys(spells).length;

	return {
		data: spellCount > 0 ? { spells, weaknesses } : null,
		spellCount,
		hasWeaknesses: weaknesses != null,
	};
}

export function buildSpellsFromLiveCatalog(
	definitions: readonly SpellDefinitionView[],
): Record<string, MageSpellRecord> {
	const output: Record<string, MageSpellRecord> = {};
	const usedKeys = new Set<string>();
	const sorted = [...definitions].sort((left, right) => left.id - right.id);

	for (const definition of sorted) {
		const classified = classifySpellDefinition(definition);
		if (classified == null) {
			continue;
		}
		const spellKey = spellKeyFromName(definition.name, definition.id, usedKeys);
		usedKeys.add(spellKey);
		output[spellKey] = classified;
	}

	return output;
}

export function classifySpellDefinition(
	spell: SpellDefinitionView,
): MageSpellRecord | null {
	const school = classifySchool(spell.school);
	if (school == null) {
		return null;
	}

	const targetKind = classifyTargetKind(spell);
	const damageType = classifyDamageType(spell.category);
	const spellType = classifySpellType(
		spell.category,
		spell.description,
		school,
	);
	if (spellType == null) {
		return null;
	}
	if (spellType === "vuln" && targetKind === "self") {
		return null;
	}

	const range = targetKind === "self" ? null : finalSpellRange(spell);
	return {
		name: spell.name,
		spellId: spell.id,
		school,
		type: spellType,
		difficulty: spell.power,
		damageType,
		range,
		targetKind,
	};
}

export function normalizeCreatureWeaknesses(
	raw: unknown,
): CreatureWeaknessesData | null {
	if (!isRecord(raw)) {
		return null;
	}
	if (
		raw.schemaVersion !== CREATURE_WEAKNESSES_SCHEMA_VERSION ||
		!Array.isArray(raw.profiles) ||
		!isRecord(raw.types) ||
		!isRecord(raw.wcids)
	) {
		return null;
	}

	const profiles: CreatureDamageProfile[] = [];
	for (const entry of raw.profiles) {
		const profile = normalizeProfile(entry);
		if (profile == null) {
			return null;
		}
		profiles.push(profile);
	}

	const types: Record<string, CreatureTypeFallback> = {};
	for (const [key, entry] of Object.entries(raw.types)) {
		const normalized = normalizeTypeFallback(entry, profiles.length);
		if (normalized == null) {
			return null;
		}
		types[key] = normalized;
	}

	const wcids: Record<string, CreatureWcidEntry> = {};
	for (const [key, entry] of Object.entries(raw.wcids)) {
		const normalized = normalizeWcidEntry(entry, profiles.length);
		if (normalized == null) {
			return null;
		}
		wcids[key] = normalized;
	}

	return {
		schemaVersion: raw.schemaVersion,
		profiles,
		types,
		wcids,
	};
}

export function filterMageDataSpells(
	data: MageData | null,
	bannedSpellIds: number[],
): MageData | null {
	if (data == null || bannedSpellIds.length === 0) {
		return data;
	}

	const bannedSpellIdSet = new Set(bannedSpellIds);
	if (bannedSpellIdSet.size === 0) {
		return data;
	}

	const filteredSpells = Object.fromEntries(
		Object.entries(data.spells).filter(
			([, spell]) => !bannedSpellIdSet.has(spell.spellId),
		),
	);

	if (Object.keys(filteredSpells).length === Object.keys(data.spells).length) {
		return data;
	}

	return {
		...data,
		spells: filteredSpells,
	};
}

function classifySchool(rawSchool: string): MageSpellSchool | null {
	const normalized = rawSchool.trim().toLowerCase().replace(/\s+/g, "");
	switch (normalized) {
		case "war":
		case "warmagic":
			return "war";
		case "life":
		case "lifemagic":
			return "life";
		case "void":
		case "voidmagic":
			return "void";
		default:
			return null;
	}
}

function classifyTargetKind(spell: SpellDefinitionView): MageTargetKind {
	if (
		spell.castingRoute === "self-target" ||
		(spell.bitfield & SELF_TARGETED_FLAG) !== 0 ||
		spell.name.includes(" Self")
	) {
		return "self";
	}
	return "other";
}

function classifySpellType(
	category: number,
	description: string,
	school: MageSpellSchool,
): MageSpellType | null {
	if (HEAL_CATEGORY_IDS.has(category)) {
		return "heal";
	}
	if (REVITALIZE_CATEGORY_IDS.has(category)) {
		return "revitalize";
	}
	if (VULN_CATEGORY_DAMAGE_TYPES.has(category)) {
		return "vuln";
	}
	if (ATTACK_CATEGORY_DAMAGE_TYPES.has(category)) {
		return "attack";
	}
	if (RESOURCE_TRANSFER_CATEGORY_IDS.has(category) && school === "life") {
		return classifyResourceTransferSpellType(category, description);
	}
	return null;
}

function classifyResourceTransferSpellType(
	category: number,
	description: string,
): MageSpellType | null {
	const source = resourceTransferSourceForCategory(category);
	if (source == null) {
		return null;
	}
	const destination =
		resourceTransferDestinationForDescription(description) ?? source;
	return `${source}-to-${destination}` as MageSpellType;
}

function resourceTransferSourceForCategory(
	category: number,
): ResourceTransferSource | null {
	switch (category) {
		case 87:
		case 88:
			return "health";
		case 89:
		case 90:
			return "stamina";
		case 91:
		case 92:
			return "mana";
		default:
			return null;
	}
}

function resourceTransferDestinationForDescription(
	description: string,
): ResourceTransferSource | null {
	const lower = description.toLowerCase();
	if (lower.includes("to his/her health")) {
		return "health";
	}
	if (lower.includes("to his/her mana")) {
		return "mana";
	}
	if (lower.includes("to his/her stamina")) {
		return "stamina";
	}
	return null;
}

function classifyDamageType(category: number): MageDamageType | null {
	return (
		ATTACK_CATEGORY_DAMAGE_TYPES.get(category) ??
		VULN_CATEGORY_DAMAGE_TYPES.get(category) ??
		null
	);
}

function finalSpellRange(spell: SpellDefinitionView): number | null {
	const range = Math.min(
		spell.baseRangeConstant + spell.power * spell.baseRangeMod,
		MAX_SPELL_RANGE_OUTDOORS,
	);
	if (range <= 0.0) {
		return null;
	}
	return Math.round(range * 100) / 100;
}

function spellKeyFromName(
	name: string,
	spellId: number,
	usedKeys: Set<string>,
): string {
	const normalizedName = name
		.toLowerCase()
		.trim()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-+|-+$/g, "");
	const baseKey = normalizedName || `spell-${spellId}`;
	return usedKeys.has(baseKey) ? `${baseKey}-${spellId}` : baseKey;
}

function normalizeProfile(value: unknown): CreatureDamageProfile | null {
	if (!isRecord(value) || !Array.isArray(value.tiers)) {
		return null;
	}
	const tiers: ArtifactDamageElement[][] = [];
	for (const tier of value.tiers) {
		if (!Array.isArray(tier) || !tier.every(isArtifactDamageElement)) {
			return null;
		}
		tiers.push(tier);
	}
	let immune: ArtifactDamageElement[] | undefined;
	if (value.immune !== undefined) {
		if (
			!Array.isArray(value.immune) ||
			!value.immune.every(isArtifactDamageElement)
		) {
			return null;
		}
		immune = value.immune;
	}
	return immune == null ? { tiers } : { tiers, immune };
}

function normalizeTypeFallback(
	value: unknown,
	profileCount: number,
): CreatureTypeFallback | null {
	if (
		!isRecord(value) ||
		typeof value.name !== "string" ||
		!isProfileIndex(value.magic, profileCount)
	) {
		return null;
	}
	if (value.phys !== undefined && !isProfileIndex(value.phys, profileCount)) {
		return null;
	}
	return value.phys === undefined
		? { name: value.name, magic: value.magic }
		: { name: value.name, magic: value.magic, phys: value.phys };
}

function normalizeWcidEntry(
	value: unknown,
	profileCount: number,
): CreatureWcidEntry | null {
	if (!isRecord(value) || !isProfileIndex(value.magic, profileCount)) {
		return null;
	}
	if (
		value.ct !== undefined &&
		(typeof value.ct !== "number" || !Number.isInteger(value.ct))
	) {
		return null;
	}
	if (value.phys !== undefined && !isProfileIndex(value.phys, profileCount)) {
		return null;
	}
	if (
		value.nether !== undefined &&
		(typeof value.nether !== "string" || !VALID_NETHER.has(value.nether))
	) {
		return null;
	}
	if (
		value.flags !== undefined &&
		(!Array.isArray(value.flags) ||
			!value.flags.every(
				(flag) => typeof flag === "string" && VALID_FLAGS.has(flag),
			))
	) {
		return null;
	}
	const entry: CreatureWcidEntry = { magic: value.magic };
	if (value.ct !== undefined) {
		entry.ct = value.ct;
	}
	if (value.phys !== undefined) {
		entry.phys = value.phys;
	}
	if (value.nether !== undefined) {
		entry.nether = value.nether as NetherAffinity;
	}
	if (value.flags !== undefined) {
		entry.flags = value.flags as CombatFlag[];
	}
	return entry;
}

function isProfileIndex(value: unknown, profileCount: number): value is number {
	return (
		typeof value === "number" &&
		Number.isInteger(value) &&
		value >= 0 &&
		value < profileCount
	);
}

function isArtifactDamageElement(
	value: unknown,
): value is ArtifactDamageElement {
	return typeof value === "string" && VALID_ELEMENTS.has(value);
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return value != null && typeof value === "object" && !Array.isArray(value);
}
