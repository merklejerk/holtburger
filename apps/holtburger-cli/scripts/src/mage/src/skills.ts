import type { MageSkillName, SkillSnapshot, TrainingLevel } from "./types";

type CharacterSheetSkillEntry = {
	stat?: {
		skill_type?: string;
		current?: number;
		training?: TrainingLevel;
	};
};

const MAGE_SKILLS: ReadonlyArray<
	readonly [key: string, skillId: number, skillName: MageSkillName]
> = [
	["healing", 21, "Healing"],
	["life", 33, "LifeMagic"],
	["war", 34, "WarMagic"],
	["void", 43, "VoidMagic"],
];

export function isSkillUsable(
	skill: SkillSnapshot | null | undefined,
): boolean {
	return (
		skill != null &&
		skill.training !== "Unusable" &&
		skill.training !== "Untrained"
	);
}

export function currentSkills(): Map<string, SkillSnapshot> {
	const sheet = HB.sheet() as { skills?: CharacterSheetSkillEntry[] } | null;
	const skills = new Map<string, SkillSnapshot>();
	if (sheet == null || !Array.isArray(sheet.skills)) {
		return skills;
	}

	for (const [debugId, skillId, targetName] of MAGE_SKILLS) {
		const entry = sheet.skills.find(
			(candidate) => candidate.stat?.skill_type === targetName,
		);
		const stat = entry?.stat;
		if (
			stat == null ||
			typeof stat.current !== "number" ||
			stat.training == null
		) {
			continue;
		}

		skills.set(debugId, {
			skillId,
			effective: stat.current,
			training: stat.training,
		});
	}

	return skills;
}

export function currentSpellbook(): Set<number> {
	const spellbook = HB.spellbook();
	const ids = Array.isArray(spellbook?.knownSpells)
		? spellbook.knownSpells
		: [];
	return new Set(ids.map((spellId) => spellId & 0x7fffffff));
}
