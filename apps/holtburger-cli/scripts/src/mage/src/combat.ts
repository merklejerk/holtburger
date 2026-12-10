import {
	MAX_VULN_ATTEMPTS_PER_TARGET,
	SELF_HEALTH_THRESHOLD,
	SELF_MANA_THRESHOLD,
	SELF_STAMINA_THRESHOLD,
} from "./constants";
import {
	assessTargetWeakness,
	chooseBestSpell,
	knownAttackSpells,
} from "./domain/spells";
import { isMonsterCandidateInCombatRange } from "./domain/targeting";
import { choosePartyHealTarget, choosePartyRevitalizeTarget } from "./party";
import {
	castSpell,
	logMageInfo,
	hasRecentHealingKitSuccess,
	useHealingKitOnTarget,
	vulnerabilityPolicyForTarget,
} from "./runtime-actions";
import { isAttackCandidate, ratio } from "./runtime-helpers";
import { isSkillUsable } from "./skills";
import type {
	AttackTarget,
	FellowshipMember,
	MageData,
	MageRuntimeState,
	MageSpellRecord,
	MonsterCandidate,
	SkillSnapshot,
} from "./types";

export function collectMonsterCandidates(
	self: SelfView,
	partyLeader: FellowshipMember | null,
	maxAttackRange: number,
	maxAggroDistance: number,
): MonsterCandidate[] {
	const searchRange = Math.min(maxAggroDistance, maxAttackRange);
	const monsters = HB.entities({
		maxDistance: searchRange,
		category: "monster",
	}).filter(isAttackCandidate);

	return monsters
		.map((monster) => ({
			guid: monster.guid,
			weenieId: monster.wcid,
			position: monster.position,
			distanceToSelf: HB.distance(self.guid, monster.guid),
			distanceToParty: partyLeader
				? HB.distance(partyLeader.guid, monster.guid)
				: 0,
		}))
		.filter((candidate) =>
			isMonsterCandidateInCombatRange(
				candidate,
				maxAttackRange,
				maxAggroDistance,
			),
		);
}

export function maybeRestoreMana(
	state: MageRuntimeState,
	self: SelfView,
	spells: MageSpellRecord[],
): boolean {
	if (ratio(self.mana, self.manaMax) >= SELF_MANA_THRESHOLD) {
		return false;
	}

	if (ratio(self.stamina, self.staminaMax) >= SELF_STAMINA_THRESHOLD) {
		const manaSpell = chooseBestSpell(
			spells,
			{
				school: "life",
				type: "stamina-to-mana",
				targetKind: "self",
				targetGuid: self.guid,
				selfGuid: self.guid,
				preferredSpellIds: state.config.preferredSpellIds,
			},
			HB.distance,
		);
		if (manaSpell && castSpell(state, manaSpell, self.guid)) {
			return true;
		}
	}

	return false;
}

export function maybeRestoreStamina(
	state: MageRuntimeState,
	self: SelfView,
	spells: MageSpellRecord[],
): boolean {
	if (ratio(self.stamina, self.staminaMax) >= SELF_STAMINA_THRESHOLD) {
		return false;
	}

	const revitalizeSpell = chooseBestSpell(
		spells,
		{
			school: "life",
			type: "revitalize",
			targetKind: "self",
			targetGuid: self.guid,
			selfGuid: self.guid,
			preferredSpellIds: state.config.preferredSpellIds,
		},
		HB.distance,
	);
	if (revitalizeSpell) {
		return castSpell(state, revitalizeSpell, self.guid);
	}

	return false;
}

export function maybeRestoreHealth(
	state: MageRuntimeState,
	self: SelfView,
	spells: MageSpellRecord[],
	skills: Map<string, SkillSnapshot>,
): boolean {
	if (ratio(self.health, self.healthMax) >= SELF_HEALTH_THRESHOLD) {
		return false;
	}

	if (
		isSkillUsable(skills.get("healing")) &&
		hasRecentHealingKitSuccess(state, self.guid)
	) {
		return true;
	}

	if (
		isSkillUsable(skills.get("healing")) &&
		useHealingKitOnTarget(state, self.guid)
	) {
		return true;
	}

	const revitalizeSpell = chooseBestSpell(
		spells,
		{
			school: "life",
			type: "heal",
			targetKind: "self",
			targetGuid: self.guid,
			selfGuid: self.guid,
			preferredSpellIds: state.config.preferredSpellIds,
		},
		HB.distance,
	);
	if (revitalizeSpell) {
		return castSpell(state, revitalizeSpell, self.guid);
	}

	const transferSpell = chooseBestSpell(
		spells,
		{
			school: "life",
			type: "stamina-to-health",
			targetKind: "self",
			targetGuid: self.guid,
			selfGuid: self.guid,
			preferredSpellIds: state.config.preferredSpellIds,
		},
		HB.distance,
	);
	if (transferSpell && castSpell(state, transferSpell, self.guid)) {
		return true;
	}

	return false;
}

export function maybeHealPartyMember(
	state: MageRuntimeState,
	self: SelfView,
	spells: MageSpellRecord[],
	skills: Map<string, SkillSnapshot>,
): boolean {
	const healTargetGuid = choosePartyHealTarget(self);
	if (healTargetGuid == null) {
		return false;
	}

	if (
		isSkillUsable(skills.get("healing")) &&
		hasRecentHealingKitSuccess(state, healTargetGuid)
	) {
		return true;
	}

	if (
		isSkillUsable(skills.get("healing")) &&
		useHealingKitOnTarget(state, healTargetGuid)
	) {
		return true;
	}

	const healSpell = chooseBestSpell(
		spells,
		{
			school: "life",
			type: "heal",
			targetKind: "other",
			targetGuid: healTargetGuid,
			selfGuid: self.guid,
			preferredSpellIds: state.config.preferredSpellIds,
		},
		HB.distance,
	);
	if (healSpell && castSpell(state, healSpell, healTargetGuid)) {
		return true;
	}

	return false;
}

export function maybeRevitalizePartyMember(
	state: MageRuntimeState,
	self: SelfView,
	spells: MageSpellRecord[],
): boolean {
	const revitalizationTargetGuid = choosePartyRevitalizeTarget(self);
	if (revitalizationTargetGuid == null) {
		return false;
	}

	const revitalizeSpell = chooseBestSpell(
		spells,
		{
			school: "life",
			type: "revitalize",
			targetKind: "other",
			targetGuid: revitalizationTargetGuid,
			selfGuid: self.guid,
			preferredSpellIds: state.config.preferredSpellIds,
		},
		HB.distance,
	);
	if (
		revitalizeSpell &&
		castSpell(state, revitalizeSpell, revitalizationTargetGuid)
	) {
		return true;
	}

	return false;
}

export function maybeCastAttackSpell(
	state: MageRuntimeState,
	self: SelfView,
	data: MageData,
	spells: MageSpellRecord[],
	skills: Map<string, SkillSnapshot>,
	target: AttackTarget,
): boolean {
	const warAttackSpells = knownAttackSpells(spells, "war");
	const voidAttackSpells = knownAttackSpells(spells, "void");
	const creatureType = resolveFallbackCreatureType(data, target);
	const weakness = assessTargetWeakness(data, target.weenieId, creatureType);
	const preferredDamageTypes = weakness.preferredDamageTypes;
	const avoidDamageTypes = weakness.immuneDamageTypes;
	const vulnerabilityPolicy = vulnerabilityPolicyForTarget(state, target.guid);

	logMageInfo(
		`combat decision -> target=${describeAttackTarget(target)} war=${warAttackSpells.length} void=${voidAttackSpells.length} life=${isSkillUsable(skills.get("life")) ? "yes" : "no"} failedVulnAttempts=${vulnerabilityPolicy.failedVulnAttemptCount} preferred=${preferredDamageTypes.join(",")}${avoidDamageTypes.length > 0 ? ` immune=${avoidDamageTypes.join(",")}` : ""}`,
	);

	if (warAttackSpells.length > 0 && isSkillUsable(skills.get("war"))) {
		const warSpell = chooseBestSpell(
			warAttackSpells,
			{
				school: "war",
				type: "attack",
				targetKind: "other",
				targetGuid: target.guid,
				selfGuid: self.guid,
				preferredSpellIds: state.config.preferredSpellIds,
				preferredDamageTypes,
				avoidDamageTypes,
			},
			HB.distance,
		);
		if (warSpell != null) {
			logMageInfo(
				`war choice -> ${describeSpell(warSpell)} for ${describeAttackTarget(target)}`,
			);
			if (
				!weakness.nonProjectileMagicImmune &&
				isSkillUsable(skills.get("life")) &&
				warSpell.damageType != null &&
				vulnerabilityPolicy.failedVulnAttemptCount <
					MAX_VULN_ATTEMPTS_PER_TARGET
			) {
				const vulnSpell = chooseBestSpell(
					spells,
					{
						school: "life",
						type: "vuln",
						targetKind: "other",
						targetGuid: target.guid,
						selfGuid: self.guid,
						preferredSpellIds: state.config.preferredSpellIds,
						exactDamageType: warSpell.damageType,
					},
					HB.distance,
				);
				if (vulnSpell != null && !vulnerabilityPolicy.recentlySucceeded) {
					logMageInfo(
						`vuln choice -> ${describeSpell(vulnSpell)} for ${describeAttackTarget(target)} (attempt ${vulnerabilityPolicy.failedVulnAttemptCount + 1}/${MAX_VULN_ATTEMPTS_PER_TARGET})`,
					);
					if (castSpell(state, vulnSpell, target.guid)) {
						return true;
					}

					logMageInfo(
						`vuln cast rejected -> ${describeSpell(vulnSpell)} for ${describeAttackTarget(target)}`,
					);
					return false;
				}

				logMageInfo(
					`vuln skipped -> target=${describeAttackTarget(target)} failedAttempts=${vulnerabilityPolicy.failedVulnAttemptCount} recent=${String(vulnerabilityPolicy.recentlySucceeded)}`,
				);
			}

			logMageInfo(
				`attack cast -> ${describeSpell(warSpell)} for ${describeAttackTarget(target)}`,
			);
			return castSpell(state, warSpell, target.guid);
		}
	}

	if (voidAttackSpells.length > 0 && isSkillUsable(skills.get("void"))) {
		const voidSpell = chooseBestSpell(
			voidAttackSpells,
			{
				school: "void",
				type: "attack",
				targetKind: "other",
				targetGuid: target.guid,
				selfGuid: self.guid,
				preferredSpellIds: state.config.preferredSpellIds,
				avoidDamageTypes,
			},
			HB.distance,
		);
		if (voidSpell) {
			logMageInfo(
				`void attack cast -> ${describeSpell(voidSpell)} for ${describeAttackTarget(target)}`,
			);
			return castSpell(state, voidSpell, target.guid);
		}
	}

	return false;
}

function resolveFallbackCreatureType(
	data: MageData,
	target: AttackTarget,
): number | null {
	if (data.weaknesses == null) {
		return null;
	}
	if (
		target.weenieId != null &&
		data.weaknesses.wcids[String(target.weenieId)] != null
	) {
		return null;
	}
	const detail = HB.entity(target.guid, true);
	const raw = detail?.properties?.ints?.CreatureType;
	return typeof raw === "number" && Number.isInteger(raw) && raw > 0
		? raw
		: null;
}

function describeSpell(spell: MageSpellRecord): string {
	return `${spell.school}:${spell.type}:${spell.spellId}${spell.damageType == null ? "" : `:${spell.damageType}`}`;
}

function describeAttackTarget(target: AttackTarget): string {
	return `${target.guid}${target.weenieId == null ? "" : `:${target.weenieId}`}${target.reason == null ? "" : `:${target.reason}`}`;
}
