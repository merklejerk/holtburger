import { EMPTY_DAMAGE_TYPES, SPELL_SKILL_HEADROOM } from "../constants";
import { isSkillUsable } from "../skills";
import type {
	ArtifactDamageElement,
	ChooseSpellOptions,
	CreatureDamageProfile,
	MageDamageType,
	MageData,
	MageSpellRecord,
	SkillSnapshot,
	TargetWeaknessAssessment,
} from "../types";

const DAMAGE_TYPES_BY_PREFERENCE: MageDamageType[] = [
	"acid",
	"bludgeon",
	"cold",
	"direct",
	"fire",
	"lightning",
	"pierce",
	"slash",
	"void",
];

const EMPTY_ASSESSMENT: TargetWeaknessAssessment = {
	preferredDamageTypes: EMPTY_DAMAGE_TYPES,
	immuneDamageTypes: EMPTY_DAMAGE_TYPES,
	nonProjectileMagicImmune: false,
};

export function availableSpells(
	data: MageData,
	spellbook: Set<number>,
	skills: Map<string, SkillSnapshot>,
): MageSpellRecord[] {
	return Object.values(data.spells).filter((spell) => {
		if (!spellbook.has(spell.spellId)) {
			return false;
		}

		const skill = skills.get(spell.school);
		if (skill == null || !isSkillUsable(skill)) {
			return false;
		}

		return skill.effective >= spell.difficulty + SPELL_SKILL_HEADROOM;
	});
}

export function canTargetSpell(
	spell: MageSpellRecord,
	targetGuid: Guid | null,
	selfGuid: Guid,
): boolean {
	if (spell.targetKind === "self") {
		return targetGuid == null || targetGuid === selfGuid;
	}

	return targetGuid != null && targetGuid !== selfGuid;
}

export function spellInRange(
	spell: MageSpellRecord,
	selfGuid: Guid,
	targetGuid: Guid | null,
	distanceBetween: (left: Guid, right: Guid) => number,
): boolean {
	if (targetGuid == null || spell.range == null) {
		return true;
	}

	return distanceBetween(selfGuid, targetGuid) <= spell.range;
}

export function chooseBestSpell(
	spells: MageSpellRecord[],
	options: ChooseSpellOptions,
	distanceBetween: (left: Guid, right: Guid) => number,
): MageSpellRecord | null {
	const preferredDamageTypes =
		options.preferredDamageTypes ?? EMPTY_DAMAGE_TYPES;
	const avoided =
		options.avoidDamageTypes != null && options.avoidDamageTypes.length > 0
			? new Set(options.avoidDamageTypes)
			: null;
	const preferredSpellIds = options.preferredSpellIds ?? [];
	const candidates = spells.filter((spell) => {
		if (options.school != null && spell.school !== options.school) {
			return false;
		}
		if (options.type != null && spell.type !== options.type) {
			return false;
		}
		if (options.targetKind != null && spell.targetKind !== options.targetKind) {
			return false;
		}
		if (
			options.exactDamageType != null &&
			spell.damageType !== options.exactDamageType
		) {
			return false;
		}
		if (
			avoided != null &&
			spell.damageType != null &&
			avoided.has(spell.damageType)
		) {
			return false;
		}
		if (!canTargetSpell(spell, options.targetGuid ?? null, options.selfGuid)) {
			return false;
		}
		return spellInRange(
			spell,
			options.selfGuid,
			options.targetGuid ?? null,
			distanceBetween,
		);
	});

	if (candidates.length === 0) {
		return null;
	}

	candidates.sort((left, right) => {
		const leftPreferred = preferredDamageTypeIndex(
			preferredDamageTypes,
			left.damageType,
		);
		const rightPreferred = preferredDamageTypeIndex(
			preferredDamageTypes,
			right.damageType,
		);
		if (leftPreferred !== rightPreferred) {
			return leftPreferred - rightPreferred;
		}
		if (left.difficulty !== right.difficulty) {
			return right.difficulty - left.difficulty;
		}

		const leftPreferredSpell = preferredSpellIdIndex(
			preferredSpellIds,
			left.spellId,
		);
		const rightPreferredSpell = preferredSpellIdIndex(
			preferredSpellIds,
			right.spellId,
		);
		if (leftPreferredSpell !== rightPreferredSpell) {
			return leftPreferredSpell - rightPreferredSpell;
		}

		return left.spellId - right.spellId;
	});

	return candidates[0] ?? null;
}

export function assessTargetWeakness(
	data: MageData,
	weenieId: number | null,
	creatureType: number | null = null,
): TargetWeaknessAssessment {
	const weaknesses = data.weaknesses;
	if (weaknesses == null) {
		return EMPTY_ASSESSMENT;
	}

	const wcidEntry =
		weenieId == null ? undefined : weaknesses.wcids[String(weenieId)];
	let profile: CreatureDamageProfile | undefined;
	const nether = wcidEntry?.nether;
	let nonProjectileMagicImmune = false;

	if (wcidEntry != null) {
		profile = weaknesses.profiles[wcidEntry.magic];
		nonProjectileMagicImmune =
			wcidEntry.flags?.includes("nonProjectileMagicImmune") ?? false;
	} else if (creatureType != null) {
		const typeEntry = weaknesses.types[String(creatureType)];
		if (typeEntry != null) {
			profile = weaknesses.profiles[typeEntry.magic];
		}
	}

	if (profile == null) {
		return EMPTY_ASSESSMENT;
	}

	const immuneDamageTypes: MageDamageType[] = (profile.immune ?? []).map(
		toMageDamageType,
	);
	if (nether === "immune") {
		immuneDamageTypes.push("void");
	}
	const immuneSet = new Set<MageDamageType>(immuneDamageTypes);

	const preferredDamageTypes: MageDamageType[] = ["direct"];
	const seen = new Set<MageDamageType>(["direct"]);

	for (const tier of profile.tiers) {
		for (const elem of tier) {
			const mapped = toMageDamageType(elem);
			if (!seen.has(mapped) && !immuneSet.has(mapped)) {
				seen.add(mapped);
				preferredDamageTypes.push(mapped);
			}
		}
	}

	if (nether === "weak" && !seen.has("void")) {
		preferredDamageTypes.splice(1, 0, "void");
		seen.add("void");
	}

	for (const fallback of DAMAGE_TYPES_BY_PREFERENCE) {
		if (!seen.has(fallback) && !immuneSet.has(fallback)) {
			seen.add(fallback);
			preferredDamageTypes.push(fallback);
		}
	}

	return {
		preferredDamageTypes,
		immuneDamageTypes,
		nonProjectileMagicImmune,
	};
}

export function knownAttackSpells(
	spells: MageSpellRecord[],
	school: MageSpellRecord["school"],
): MageSpellRecord[] {
	return spells.filter(
		(spell) => spell.school === school && spell.type === "attack",
	);
}

export function maxSpellRange(spells: MageSpellRecord[]): number | null {
	const ranged = spells
		.map((spell) => spell.range)
		.filter((range): range is number => range != null);
	if (ranged.length === 0) {
		return null;
	}

	return Math.max(...ranged);
}

function toMageDamageType(element: ArtifactDamageElement): MageDamageType {
	return element === "electric" ? "lightning" : element;
}

function preferredDamageTypeIndex(
	preferredDamageTypes: MageDamageType[],
	damageType: MageDamageType | null,
): number {
	if (damageType == null) {
		return Number.POSITIVE_INFINITY;
	}

	const index = preferredDamageTypes.indexOf(damageType);
	return index === -1 ? Number.POSITIVE_INFINITY : index;
}

function preferredSpellIdIndex(
	preferredSpellIds: number[],
	spellId: number,
): number {
	const index = preferredSpellIds.indexOf(spellId);
	return index === -1 ? Number.POSITIVE_INFINITY : index;
}
