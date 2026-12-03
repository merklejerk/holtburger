import type { CharacterInfo } from "./character-sheet-contract";

type MeleeMastery = NonNullable<CharacterInfo["masteries"]["melee"]>;
type RangedMastery = NonNullable<CharacterInfo["masteries"]["ranged"]>;
type SummoningMastery = NonNullable<CharacterInfo["masteries"]["summoning"]>;
type LuminanceKind = CharacterInfo["luminanceAugmentations"][number]["kind"];
type StandardKind = CharacterInfo["augmentations"][number]["kind"];
type EnduranceTier = CharacterInfo["endurance"]["resistance"];

const MELEE_LABELS: Record<Exclude<MeleeMastery["kind"], "unknown">, string> = {
	unarmedWeapons: "Unarmed Weapons",
	swords: "Swords",
	axes: "Axes",
	maces: "Maces",
	spears: "Spears",
	daggers: "Daggers",
	staves: "Staves",
	twoHandedWeapons: "Two Handed Weapons",
};

const RANGED_LABELS: Record<
	Exclude<RangedMastery["kind"], "unknown">,
	string
> = {
	bows: "Bows",
	crossbows: "Crossbows",
	thrownWeapons: "Thrown Weapons",
	magicalSpells: "Magical Spells",
};

const SUMMONING_LABELS: Record<
	Exclude<SummoningMastery["kind"], "unknown">,
	string
> = {
	primalist: "Primalist",
	necromancer: "Necromancer",
	naturalist: "Naturalist",
};

const ENDURANCE_LABELS: Record<EnduranceTier, string> = {
	none: "None",
	poor: "Poor",
	mediocre: "Mediocre",
	hardy: "Hardy",
	resilient: "Resilient",
	indomitable: "Indomitable",
};

const LUMINANCE_LABELS: Record<LuminanceKind, string> = {
	baseDamage: "Damage Rating",
	specDamage: "Specialized Damage Rating",
	baseDamageReduction: "Damage Reduction Rating",
	specDamageReduction: "Specialized Damage Reduction Rating",
	baseCritDamage: "Critical Damage Rating",
	specCritDamage: "Specialized Critical Damage Rating",
	baseCritReduction: "Critical Damage Reduction Rating",
	specCritReduction: "Specialized Critical Damage Reduction Rating",
	surgeChance: "Aetheria Surge Chance",
	itemManaUsage: "Item Mana Usage",
	itemManaGain: "Item Mana Gain",
	healing: "Healing Rating",
	skilledCraft: "Crafting Skill Credits",
	skilledSpec: "Specialized Skill Credits",
	allSkills: "All Skills",
};

const STANDARD_LABELS: Record<StandardKind, string> = {
	innateStrength: "Innate Strength",
	innateEndurance: "Innate Endurance",
	innateCoordination: "Innate Coordination",
	innateQuickness: "Innate Quickness",
	innateFocus: "Innate Focus",
	innateSelf: "Innate Self",
	resistanceSlash: "Slash Resistance",
	resistancePierce: "Pierce Resistance",
	resistanceBlunt: "Bludgeon Resistance",
	resistanceAcid: "Acid Resistance",
	resistanceNether: "Nether Resistance",
	resistanceFire: "Fire Resistance",
	resistanceFrost: "Cold Resistance",
	resistanceLightning: "Electric Resistance",
	specializeSalvaging: "Specialize Salvaging",
	specializeItemTinkering: "Specialize Item Tinkering",
	specializeArmorTinkering: "Specialize Armor Tinkering",
	specializeMagicItemTinkering: "Specialize Magic Item Tinkering",
	specializeWeaponTinkering: "Specialize Weapon Tinkering",
	specializeGearcraft: "Specialize Gearcraft",
	extraPackSlot: "Extra Pack Slot",
	increasedCarryingCapacity: "Increased Carrying Capacity",
	lessDeathItemLoss: "Less Death Item Loss",
	spellsRemainPastDeath: "Spells Remain Past Death",
	criticalDefense: "Critical Defense",
	bonusXp: "Bonus XP",
	bonusSalvage: "Bonus Salvage",
	bonusImbueChance: "Bonus Imbue Chance",
	fasterRegen: "Faster Regeneration",
	increasedSpellDuration: "Increased Spell Duration",
	infusedCreatureMagic: "Infused Creature Magic",
	infusedItemMagic: "Infused Item Magic",
	infusedLifeMagic: "Infused Life Magic",
	infusedWarMagic: "Infused War Magic",
	infusedVoidMagic: "Infused Void Magic",
	skilledMelee: "Skilled Melee",
	skilledMissile: "Skilled Missile",
	skilledMagic: "Skilled Magic",
	damageBonus: "Damage Bonus",
	damageReduction: "Damage Reduction",
	criticalExpertise: "Critical Expertise",
	criticalPower: "Critical Power",
	jackOfAllTrades: "Jack of All Trades",
};

export function formatMeleeMastery(mastery: MeleeMastery | null): string {
	if (mastery === null) return "None";
	return mastery.kind === "unknown"
		? `Unknown (${mastery.id})`
		: MELEE_LABELS[mastery.kind];
}

export function formatRangedMastery(mastery: RangedMastery | null): string {
	if (mastery === null) return "None";
	return mastery.kind === "unknown"
		? `Unknown (${mastery.id})`
		: RANGED_LABELS[mastery.kind];
}

export function formatSummoningMastery(
	mastery: SummoningMastery | null,
): string {
	if (mastery === null) return "None";
	return mastery.kind === "unknown"
		? `Unknown (${mastery.id})`
		: SUMMONING_LABELS[mastery.kind];
}

export function formatEnduranceTier(tier: EnduranceTier): string {
	return ENDURANCE_LABELS[tier];
}

export function formatLuminanceAugmentation(kind: LuminanceKind): string {
	return LUMINANCE_LABELS[kind];
}

export function formatStandardAugmentation(kind: StandardKind): string {
	return STANDARD_LABELS[kind];
}

export function formatCharacterAge(seconds: number): string {
	const days = Math.floor(seconds / 86_400);
	const hours = Math.floor((seconds % 86_400) / 3_600);
	const minutes = Math.floor((seconds % 3_600) / 60);
	return `${days}d ${hours}h ${minutes}m`;
}

export function formatCreationTimestamp(unixSeconds: number): string {
	return new Date(unixSeconds * 1000).toLocaleString(undefined, {
		dateStyle: "medium",
		timeStyle: "short",
	});
}
