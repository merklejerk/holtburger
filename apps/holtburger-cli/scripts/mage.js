"use strict";
(() => {
  // src/constants.ts
  var MAX_AGGRO_DISTANCE = 25;
  var MAX_PARTY_DISTANCE = 10;
  var PARTY_RESUME_FACTOR = 0.9;
  var HEALING_DISTANCE = 15;
  var SELF_MANA_THRESHOLD = 0.4;
  var SELF_HEALTH_THRESHOLD = 0.6;
  var SELF_STAMINA_THRESHOLD = 0.6;
  var PARTY_HEAL_THRESHOLD = 0.6;
  var PARTY_REVITALIZE_THRESHOLD = 0.4;
  var SPELL_SKILL_HEADROOM = 30;
  var SPELL_REPEAT_SECONDS = 1.1;
  var HEALING_KIT_SUCCESS_GRACE_SECONDS = 2;
  var PENDING_SPELL_BUSY_GRACE_SECONDS = 1;
  var VULN_REPEAT_SECONDS = 10 * 60;
  var MAX_VULN_ATTEMPTS_PER_TARGET = 2;
  var FOLLOW_REPEAT_SECONDS = 1.5;
  var PENDING_SPELL_TIMEOUT_SECONDS = 8;
  var ATTACK_SPELL_TIMEOUT_SECONDS = 5;
  var EMPTY_DAMAGE_TYPES = [];

  // src/skills.ts
  var MAGE_SKILLS = [
    ["healing", 21, "Healing"],
    ["life", 33, "LifeMagic"],
    ["war", 34, "WarMagic"],
    ["void", 43, "VoidMagic"]
  ];
  function isSkillUsable(skill) {
    return skill != null && skill.training !== "Unusable" && skill.training !== "Untrained";
  }
  function currentSkills() {
    const sheet = HB.sheet();
    const skills = /* @__PURE__ */ new Map();
    if (sheet == null || !Array.isArray(sheet.skills)) {
      return skills;
    }
    for (const [debugId, skillId, targetName] of MAGE_SKILLS) {
      const entry = sheet.skills.find(
        (candidate) => candidate.stat?.skill_type === targetName
      );
      const stat = entry?.stat;
      if (stat == null || typeof stat.current !== "number" || stat.training == null) {
        continue;
      }
      skills.set(debugId, {
        skillId,
        effective: stat.current,
        training: stat.training
      });
    }
    return skills;
  }
  function currentSpellbook() {
    const spellbook = HB.spellbook();
    const ids = Array.isArray(spellbook?.knownSpells) ? spellbook.knownSpells : [];
    return new Set(ids.map((spellId) => spellId & 2147483647));
  }

  // src/domain/spells.ts
  var DAMAGE_TYPES_BY_PREFERENCE = [
    "acid",
    "bludgeon",
    "cold",
    "direct",
    "fire",
    "lightning",
    "pierce",
    "slash",
    "void"
  ];
  var EMPTY_ASSESSMENT = {
    preferredDamageTypes: EMPTY_DAMAGE_TYPES,
    immuneDamageTypes: EMPTY_DAMAGE_TYPES,
    nonProjectileMagicImmune: false
  };
  function availableSpells(data, spellbook, skills) {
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
  function canTargetSpell(spell, targetGuid, selfGuid) {
    if (spell.targetKind === "self") {
      return targetGuid == null || targetGuid === selfGuid;
    }
    return targetGuid != null && targetGuid !== selfGuid;
  }
  function spellInRange(spell, selfGuid, targetGuid, distanceBetween) {
    if (targetGuid == null || spell.range == null) {
      return true;
    }
    return distanceBetween(selfGuid, targetGuid) <= spell.range;
  }
  function chooseBestSpell(spells, options, distanceBetween) {
    const preferredDamageTypes = options.preferredDamageTypes ?? EMPTY_DAMAGE_TYPES;
    const avoided = options.avoidDamageTypes != null && options.avoidDamageTypes.length > 0 ? new Set(options.avoidDamageTypes) : null;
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
      if (options.exactDamageType != null && spell.damageType !== options.exactDamageType) {
        return false;
      }
      if (avoided != null && spell.damageType != null && avoided.has(spell.damageType)) {
        return false;
      }
      if (!canTargetSpell(spell, options.targetGuid ?? null, options.selfGuid)) {
        return false;
      }
      return spellInRange(
        spell,
        options.selfGuid,
        options.targetGuid ?? null,
        distanceBetween
      );
    });
    if (candidates.length === 0) {
      return null;
    }
    candidates.sort((left, right) => {
      const leftPreferred = preferredDamageTypeIndex(
        preferredDamageTypes,
        left.damageType
      );
      const rightPreferred = preferredDamageTypeIndex(
        preferredDamageTypes,
        right.damageType
      );
      if (leftPreferred !== rightPreferred) {
        return leftPreferred - rightPreferred;
      }
      if (left.difficulty !== right.difficulty) {
        return right.difficulty - left.difficulty;
      }
      const leftPreferredSpell = preferredSpellIdIndex(
        preferredSpellIds,
        left.spellId
      );
      const rightPreferredSpell = preferredSpellIdIndex(
        preferredSpellIds,
        right.spellId
      );
      if (leftPreferredSpell !== rightPreferredSpell) {
        return leftPreferredSpell - rightPreferredSpell;
      }
      return left.spellId - right.spellId;
    });
    return candidates[0] ?? null;
  }
  function assessTargetWeakness(data, weenieId, creatureType = null) {
    const weaknesses = data.weaknesses;
    if (weaknesses == null) {
      return EMPTY_ASSESSMENT;
    }
    const wcidEntry = weenieId == null ? void 0 : weaknesses.wcids[String(weenieId)];
    let profile;
    const nether = wcidEntry?.nether;
    let nonProjectileMagicImmune = false;
    if (wcidEntry != null) {
      profile = weaknesses.profiles[wcidEntry.magic];
      nonProjectileMagicImmune = wcidEntry.flags?.includes("nonProjectileMagicImmune") ?? false;
    } else if (creatureType != null) {
      const typeEntry = weaknesses.types[String(creatureType)];
      if (typeEntry != null) {
        profile = weaknesses.profiles[typeEntry.magic];
      }
    }
    if (profile == null) {
      return EMPTY_ASSESSMENT;
    }
    const immuneDamageTypes = (profile.immune ?? []).map(
      toMageDamageType
    );
    if (nether === "immune") {
      immuneDamageTypes.push("void");
    }
    const immuneSet = new Set(immuneDamageTypes);
    const preferredDamageTypes = ["direct"];
    const seen = /* @__PURE__ */ new Set(["direct"]);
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
      nonProjectileMagicImmune
    };
  }
  function knownAttackSpells(spells, school) {
    return spells.filter(
      (spell) => spell.school === school && spell.type === "attack"
    );
  }
  function maxSpellRange(spells) {
    const ranged = spells.map((spell) => spell.range).filter((range) => range != null);
    if (ranged.length === 0) {
      return null;
    }
    return Math.max(...ranged);
  }
  function toMageDamageType(element) {
    return element === "electric" ? "lightning" : element;
  }
  function preferredDamageTypeIndex(preferredDamageTypes, damageType) {
    if (damageType == null) {
      return Number.POSITIVE_INFINITY;
    }
    const index = preferredDamageTypes.indexOf(damageType);
    return index === -1 ? Number.POSITIVE_INFINITY : index;
  }
  function preferredSpellIdIndex(preferredSpellIds, spellId) {
    const index = preferredSpellIds.indexOf(spellId);
    return index === -1 ? Number.POSITIVE_INFINITY : index;
  }

  // src/domain/targeting.ts
  function isMonsterCandidateInCombatRange(candidate, maxAttackRange, maxAggroDistance) {
    return candidate.distanceToSelf <= Math.min(maxAggroDistance, maxAttackRange);
  }
  function updatePartySeparation(currentLatched, distanceToLeader, maxPartyDistance = MAX_PARTY_DISTANCE) {
    const partyResumeDistance = maxPartyDistance * PARTY_RESUME_FACTOR;
    if (distanceToLeader == null) {
      return {
        shouldFollow: false,
        distance: null,
        nextLatched: false
      };
    }
    if (distanceToLeader > maxPartyDistance) {
      return {
        shouldFollow: true,
        distance: distanceToLeader,
        nextLatched: true
      };
    }
    if (currentLatched && distanceToLeader <= partyResumeDistance) {
      return {
        shouldFollow: false,
        distance: distanceToLeader,
        nextLatched: false
      };
    }
    return {
      shouldFollow: currentLatched,
      distance: distanceToLeader,
      nextLatched: currentLatched
    };
  }
  function selectAttackTarget(candidates, hasPartyLeader) {
    const sorted = [...candidates].sort((left, right) => {
      if (hasPartyLeader) {
        if (left.distanceToParty !== right.distanceToParty) {
          return left.distanceToParty - right.distanceToParty;
        }
      } else if (left.distanceToSelf !== right.distanceToSelf) {
        return left.distanceToSelf - right.distanceToSelf;
      }
      return left.guid - right.guid;
    });
    const chosen = sorted[0] ?? null;
    if (chosen == null) {
      return {
        nextCombatTargetGuid: null,
        target: null
      };
    }
    return {
      nextCombatTargetGuid: chosen.guid,
      target: {
        guid: chosen.guid,
        reason: hasPartyLeader ? "party-nearest-monster" : "nearest-monster",
        weenieId: chosen.weenieId
      }
    };
  }

  // src/runtime-helpers.ts
  function ratio(current, max) {
    return max > 0 ? current / max : 0;
  }
  function entitySummary(entity) {
    if (entity == null) {
      return null;
    }
    return "summary" in entity ? entity.summary : entity;
  }
  function isDefeated(entity) {
    const summary = entitySummary(entity);
    return summary?.isDead === true;
  }
  function isAttackCandidate(entity) {
    const summary = entitySummary(entity);
    return summary != null && summary.category === "monster" && summary.isHostile && !summary.isDead;
  }

  // src/party.ts
  function currentFellowship() {
    const social = HB.social();
    const fellowship = social?.fellowship;
    if (fellowship == null || typeof fellowship !== "object" || Array.isArray(fellowship) || !Array.isArray(fellowship.members)) {
      return null;
    }
    return fellowship;
  }
  function partyLeaderMember(party) {
    if (party == null || party.leader_guid == null) {
      return null;
    }
    return party.members.find(
      (member) => member.guid === party.leader_guid && HB.entity(member.guid) != null
    ) ?? null;
  }
  function choosePartyHealTarget(self) {
    return choosePartyMemberBelowThreshold(
      self,
      PARTY_HEAL_THRESHOLD,
      (member) => member.max_health > 0 ? ratio(member.current_health, member.max_health) : null
    );
  }
  function choosePartyRevitalizeTarget(self) {
    return choosePartyMemberBelowThreshold(
      self,
      PARTY_REVITALIZE_THRESHOLD,
      (member) => member.max_stamina > 0 ? ratio(member.current_stamina, member.max_stamina) : null
    );
  }
  function choosePartyMemberBelowThreshold(self, threshold, percentForMember) {
    const party = currentFellowship();
    if (!party) {
      return null;
    }
    const candidates = [];
    for (const member of party.members) {
      if (member.guid === self.guid) {
        continue;
      }
      const percent = percentForMember(member);
      if (percent == null || percent >= threshold) {
        continue;
      }
      const distance = HB.distance(self.guid, member.guid);
      if (!Number.isFinite(distance) || distance > HEALING_DISTANCE) {
        continue;
      }
      if (isDefeated(HB.entity(member.guid))) {
        continue;
      }
      candidates.push({
        guid: member.guid,
        percent,
        distance
      });
    }
    if (candidates.length === 0) {
      return null;
    }
    candidates.sort((left, right) => {
      if (left.percent !== right.percent) {
        return left.percent - right.percent;
      }
      if (left.distance !== right.distance) {
        return left.distance - right.distance;
      }
      return left.guid - right.guid;
    });
    return candidates[0]?.guid ?? null;
  }

  // src/runtime-actions.ts
  function steeringGoal(self) {
    if (self.navigation == null || typeof self.navigation !== "object" || Array.isArray(self.navigation)) {
      return null;
    }
    return self.navigation.goal ?? null;
  }
  function isFollowingTarget(self, targetGuid) {
    const goal = steeringGoal(self);
    if (goal?.kind !== "follow") {
      return false;
    }
    return targetGuid == null || goal.target === targetGuid;
  }
  function logMageInfo(message) {
    HB.debugLog(`mage: ${message}`);
  }
  function issueAction(state2, key, minIntervalSeconds, action) {
    const lastIssuedAt = state2.actionTimes.get(key);
    if (lastIssuedAt != null && state2.elapsedSeconds - lastIssuedAt < minIntervalSeconds) {
      return false;
    }
    state2.actionTimes.set(key, state2.elapsedSeconds);
    action();
    return true;
  }
  function castSpell(state2, spell, targetGuid) {
    if (spellcastBlocksPlanning(state2)) {
      return false;
    }
    const actionKey = `cast:${spell.spellId}:${targetGuid ?? "self"}`;
    return issueAction(state2, actionKey, SPELL_REPEAT_SECONDS, () => {
      const request = createSpellcastRequest(state2, spell, targetGuid);
      state2.spellcast = {
        phase: "awaiting_busy",
        request
      };
      logMageInfo(
        `cast start -> ${describeSpellcastRequest(request)} at ${state2.elapsedSeconds.toFixed(2)}s`
      );
      HB.castSpell(spell.spellId, targetGuid);
    });
  }
  function currentSpellcastRequest(state2) {
    return state2.spellcast.phase === "idle" ? null : state2.spellcast.request;
  }
  function spellcastBlocksPlanning(state2) {
    return state2.spellcast.phase !== "idle";
  }
  function resolveSpellcastFromChatMessage(state2, chatEvent, targetName) {
    const request = currentSpellcastRequest(state2);
    if (request == null) {
      return false;
    }
    const expectedTargetName = request.targetName ?? targetName;
    if (request.kind === "vulnerability") {
      if (isResistMessage(chatEvent, expectedTargetName)) {
        return finalizeSpellcast(state2, { kind: "resisted" }) != null;
      }
      if (isVulnerabilityLandingMessage(request, chatEvent, expectedTargetName)) {
        return finalizeSpellcast(state2, { kind: "succeeded" }) != null;
      }
      return false;
    }
    if (request.kind === "attack") {
      if (isResistMessage(chatEvent, expectedTargetName)) {
        return finalizeSpellcast(state2, { kind: "resisted" }) != null;
      }
      if (isAttackBlockedMessage(chatEvent, expectedTargetName)) {
        return finalizeSpellcast(state2, { kind: "fizzled" }) != null;
      }
      if (isAttackLandingMessage(request, chatEvent, expectedTargetName)) {
        return finalizeSpellcast(state2, { kind: "succeeded" }) != null;
      }
      return false;
    }
    return false;
  }
  function resolveSpellcastFromCombatFeedback(state2, feedback) {
    const request = currentSpellcastRequest(state2);
    if (request == null || request.kind !== "attack") {
      return false;
    }
    switch (feedback.kind) {
      case "victim-notification":
      case "killer-notification":
        return finalizeSpellcast(state2, { kind: "succeeded" }) != null;
      case "attack-done":
        return feedback.ok === false || feedback.error != null && feedback.error !== "None" ? resolveSpellcastFromWeenieError(state2) : false;
      default:
        return false;
    }
  }
  function observeSpellCastBusy(state2) {
    if (state2.spellcast.phase !== "awaiting_busy") {
      return;
    }
    state2.spellcast = {
      phase: "active",
      request: state2.spellcast.request,
      busySince: state2.elapsedSeconds
    };
    logMageInfo(
      `cast busy -> ${describeSpellcastRequest(state2.spellcast.request)} at ${state2.elapsedSeconds.toFixed(2)}s`
    );
  }
  function resolveSpellcastFromIdle(state2) {
    if (state2.spellcast.phase === "idle") {
      return false;
    }
    if (state2.spellcast.phase === "awaiting_busy") {
      const pendingAge = state2.elapsedSeconds - state2.spellcast.request.issuedAt;
      if (pendingAge < PENDING_SPELL_BUSY_GRACE_SECONDS) {
        return false;
      }
      return finalizeSpellcast(state2, { kind: "fizzled" }) != null;
    }
    if (state2.spellcast.request.kind === "attack" || state2.spellcast.request.kind === "vulnerability") {
      return false;
    }
    return finalizeSpellcast(state2, { kind: "succeeded" }) != null;
  }
  function resolveSpellcastFromTimeout(state2) {
    const request = currentSpellcastRequest(state2);
    if (request == null) {
      return false;
    }
    const timeoutSeconds = request.kind === "attack" ? ATTACK_SPELL_TIMEOUT_SECONDS : PENDING_SPELL_TIMEOUT_SECONDS;
    if (state2.elapsedSeconds - request.issuedAt < timeoutSeconds) {
      return false;
    }
    return finalizeSpellcast(
      state2,
      request.kind === "attack" ? { kind: "missed" } : { kind: "timed_out" }
    ) != null;
  }
  function resolveSpellcastFromWeenieError(state2) {
    return interruptSpellcast(state2, "weenie_error");
  }
  function interruptSpellcast(state2, reason) {
    return finalizeSpellcast(state2, {
      kind: "interrupted",
      reason
    }) != null;
  }
  function cancelCombatPlanning(state2) {
    const hadSpellcast = spellcastBlocksPlanning(state2);
    const hadHealingKitUse = healingKitUseBlocksPlanning(state2);
    const hadCombatTarget = state2.combatTargetGuid != null;
    const hadMissHistory = state2.attackPolicy.lastMissedAttackByTarget.size > 0;
    if (hadSpellcast) {
      interruptSpellcast(state2, "teleport");
    }
    if (hadHealingKitUse) {
      clearHealingKitUse(state2);
    }
    clearCombatTarget(state2);
    state2.attackPolicy.lastMissedAttackByTarget.clear();
    return hadSpellcast || hadHealingKitUse || hadCombatTarget || hadMissHistory;
  }
  function hasRecentVulnerabilityCast(state2, targetGuid) {
    const lastAppliedAt = state2.vulnerabilityPolicy.lastSuccessfulVulnAtByTarget.get(targetGuid);
    return lastAppliedAt != null && state2.elapsedSeconds - lastAppliedAt < VULN_REPEAT_SECONDS;
  }
  function failedVulnAttemptCount(state2, targetGuid) {
    return state2.vulnerabilityPolicy.failedVulnAttemptsByTarget.get(targetGuid) ?? 0;
  }
  function hasRecentMissedAttack(state2, self, target) {
    const record = state2.attackPolicy.lastMissedAttackByTarget.get(target.guid);
    if (record == null || self.position == null) {
      return false;
    }
    if (state2.elapsedSeconds - record.missedAt >= PENDING_SPELL_TIMEOUT_SECONDS) {
      return false;
    }
    const currentRay = createAttackRaySnapshot(self.position, target.position);
    if (currentRay == null) {
      return false;
    }
    return isSimilarAttackRay(record.ray, currentRay);
  }
  function vulnerabilityPolicyForTarget(state2, targetGuid) {
    return {
      failedVulnAttemptCount: failedVulnAttemptCount(state2, targetGuid),
      recentlySucceeded: hasRecentVulnerabilityCast(state2, targetGuid)
    };
  }
  function clearHealingKitHistory(state2, targetGuid) {
    if (state2.healingKitPolicy.pendingUse?.targetGuid === targetGuid) {
      clearHealingKitUse(state2);
    }
    state2.healingKitPolicy.lastSuccessfulUseAtByTarget.delete(targetGuid);
  }
  function hasRecentHealingKitSuccess(state2, targetGuid) {
    const lastAppliedAt = state2.healingKitPolicy.lastSuccessfulUseAtByTarget.get(targetGuid);
    return lastAppliedAt != null && state2.elapsedSeconds - lastAppliedAt < HEALING_KIT_SUCCESS_GRACE_SECONDS;
  }
  function clearVulnerabilityAttemptHistory(state2, targetGuid) {
    state2.vulnerabilityPolicy.failedVulnAttemptsByTarget.delete(targetGuid);
  }
  function clearAttackHistory(state2, targetGuid) {
    state2.attackPolicy.lastMissedAttackByTarget.delete(targetGuid);
  }
  function clearCombatTarget(state2) {
    state2.combatTargetGuid = null;
  }
  function setCombatTarget(state2, targetGuid) {
    state2.combatTargetGuid = targetGuid;
  }
  function resolveCombatTarget(state2, self, partyLeader, maxAttackRange) {
    const combatTargetGuid = state2.combatTargetGuid;
    if (combatTargetGuid == null) {
      return null;
    }
    const entity = entitySummary(HB.entity(combatTargetGuid));
    if (entity == null) {
      clearCombatTarget(state2);
      return null;
    }
    if (!isAttackCandidate(entity)) {
      clearCombatTarget(state2);
      return null;
    }
    const candidate = {
      guid: entity.guid,
      weenieId: entity.wcid,
      position: entity.position,
      distanceToSelf: HB.distance(self.guid, entity.guid),
      distanceToParty: partyLeader != null ? HB.distance(partyLeader.guid, entity.guid) : 0
    };
    if (!isMonsterCandidateInCombatRange(
      candidate,
      maxAttackRange,
      state2.maxAggroDistance
    )) {
      clearCombatTarget(state2);
      return null;
    }
    return entity;
  }
  function followPartyLeader(state2, self, partyLeader) {
    const currentGoal = steeringGoal(self);
    if (partyLeader == null) {
      if (currentGoal?.kind === "follow") {
        HB.stopMovement();
      }
      return false;
    }
    if (partyLeader.guid === self.guid) {
      if (currentGoal?.kind === "follow" && currentGoal.target !== partyLeader.guid) {
        HB.stopMovement();
      }
      return false;
    }
    if (currentGoal?.kind === "follow" && currentGoal.target === partyLeader.guid) {
      return true;
    }
    return issueAction(
      state2,
      `follow:${partyLeader.guid}`,
      FOLLOW_REPEAT_SECONDS,
      () => {
        logMageInfo(`follow -> ${partyLeader.guid}`);
        HB.stopCombat();
        HB.follow(partyLeader.guid);
      }
    );
  }
  function firstHealingKit() {
    const inventory = HB.inventory();
    for (const container of inventory.containers) {
      for (const itemGuid of container.items) {
        const item = entitySummary(HB.entity(itemGuid));
        if (item?.category === "healing_kit") {
          return item.guid;
        }
      }
    }
    return null;
  }
  function useHealingKitOnTarget(state2, targetGuid) {
    if (healingKitUseBlocksPlanning(state2)) {
      return false;
    }
    if (hasRecentHealingKitSuccess(state2, targetGuid)) {
      return false;
    }
    const kitGuid = firstHealingKit();
    if (kitGuid == null) {
      return false;
    }
    const target = entitySummary(HB.entity(targetGuid));
    state2.healingKitPolicy.pendingUse = {
      targetGuid,
      targetName: normalizeCastName(target?.name?.trim() ?? null),
      kitGuid,
      issuedAt: state2.elapsedSeconds
    };
    logMageInfo(
      `heal-kit start -> ${describeHealingKitUse(state2.healingKitPolicy.pendingUse)} at ${state2.elapsedSeconds.toFixed(2)}s`
    );
    HB.useItem(kitGuid, targetGuid);
    return true;
  }
  function healingKitUseBlocksPlanning(state2) {
    return state2.healingKitPolicy.pendingUse != null;
  }
  function resolveHealingKitUseFromChatMessage(state2, chatEvent, targetName) {
    const request = state2.healingKitPolicy.pendingUse;
    if (request == null) {
      return false;
    }
    const expectedTargetName = request.targetName ?? targetName;
    if (expectedTargetName == null) {
      return false;
    }
    if (isHealingKitFailureMessage(chatEvent, expectedTargetName)) {
      clearHealingKitUse(state2);
      logMageInfo(
        `heal-kit failed -> ${describeHealingKitUse(request)} at ${state2.elapsedSeconds.toFixed(2)}s`
      );
      return true;
    }
    if (isHealingKitSuccessMessage(chatEvent, expectedTargetName)) {
      state2.healingKitPolicy.lastSuccessfulUseAtByTarget.set(
        request.targetGuid,
        state2.elapsedSeconds
      );
      clearHealingKitUse(state2);
      logMageInfo(
        `heal-kit succeeded -> ${describeHealingKitUse(request)} at ${state2.elapsedSeconds.toFixed(2)}s`
      );
      return true;
    }
    return false;
  }
  function resolveHealingKitUseFromTimeout(state2) {
    const request = state2.healingKitPolicy.pendingUse;
    if (request == null) {
      return false;
    }
    if (state2.elapsedSeconds - request.issuedAt < PENDING_SPELL_TIMEOUT_SECONDS) {
      return false;
    }
    clearHealingKitUse(state2);
    logMageInfo(
      `heal-kit timeout -> ${describeHealingKitUse(request)} at ${state2.elapsedSeconds.toFixed(2)}s`
    );
    return true;
  }
  function clearNonMageInteraction(state2, self) {
    const combat = HB.combat();
    if (combat.state !== "idle" && combat.target != null) {
      return issueAction(state2, `cancel:combat:${combat.target}`, 0.5, () => {
        HB.stopCombat();
      });
    }
    const goal = steeringGoal(self);
    if (goal?.kind === "approach") {
      return issueAction(
        state2,
        `cancel:approach:${goal.target ?? 0}`,
        0.5,
        () => {
          HB.stopMovement();
        }
      );
    }
    return false;
  }
  function createSpellcastRequest(state2, spell, targetGuid) {
    const self = HB.self();
    const target = targetGuid == null ? null : entitySummary(HB.entity(targetGuid));
    const targetName = normalizeCastName(target?.name?.trim() ?? null);
    return {
      spellName: normalizeCastName(spell.name ?? null),
      targetName,
      spellId: spell.spellId,
      targetGuid,
      damageType: spell.damageType,
      kind: spellcastKindForSpell(spell),
      issuedAt: state2.elapsedSeconds,
      attackRay: spell.type === "attack" && self?.position != null && target != null ? createAttackRaySnapshot(self.position, target.position) : null
    };
  }
  function spellcastKindForSpell(spell) {
    switch (spell.type) {
      case "attack":
        return "attack";
      case "vuln":
        return "vulnerability";
      case "heal":
        return "heal";
      case "revitalize":
        return "revitalize";
      default:
        return "transfer";
    }
  }
  function finalizeSpellcast(state2, outcome) {
    const request = currentSpellcastRequest(state2);
    if (request == null) {
      return null;
    }
    const resolution = {
      request,
      outcome,
      resolvedAt: state2.elapsedSeconds
    };
    applyAttackOutcome(state2, resolution);
    applyVulnerabilityOutcome(state2, resolution);
    logSpellcastResolution(state2, resolution);
    state2.spellcast = { phase: "idle" };
    return resolution;
  }
  function applyAttackOutcome(state2, resolution) {
    const targetGuid = resolution.request.targetGuid;
    if (resolution.request.kind !== "attack" || targetGuid == null) {
      return;
    }
    if (resolution.outcome.kind === "missed") {
      if (resolution.request.attackRay != null) {
        state2.attackPolicy.lastMissedAttackByTarget.set(targetGuid, {
          missedAt: state2.elapsedSeconds,
          ray: resolution.request.attackRay
        });
      }
      if (state2.combatTargetGuid === targetGuid) {
        clearCombatTarget(state2);
      }
      return;
    }
    state2.attackPolicy.lastMissedAttackByTarget.delete(targetGuid);
  }
  function applyVulnerabilityOutcome(state2, resolution) {
    const targetGuid = resolution.request.targetGuid;
    if (resolution.request.kind !== "vulnerability" || targetGuid == null) {
      return;
    }
    switch (resolution.outcome.kind) {
      case "succeeded":
        state2.vulnerabilityPolicy.lastSuccessfulVulnAtByTarget.set(
          targetGuid,
          state2.elapsedSeconds
        );
        state2.vulnerabilityPolicy.failedVulnAttemptsByTarget.delete(targetGuid);
        return;
      case "resisted":
      case "fizzled":
      case "timed_out":
        incrementVulnerabilityAttempt(state2, targetGuid);
        return;
      case "interrupted":
        if (resolution.outcome.reason === "weenie_error") {
          incrementVulnerabilityAttempt(state2, targetGuid);
        }
        return;
    }
  }
  function incrementVulnerabilityAttempt(state2, targetGuid) {
    const nextAttemptCount = failedVulnAttemptCount(state2, targetGuid) + 1;
    state2.vulnerabilityPolicy.failedVulnAttemptsByTarget.set(
      targetGuid,
      nextAttemptCount
    );
    return nextAttemptCount;
  }
  function logSpellcastResolution(state2, resolution) {
    const description = describeSpellcastRequest(resolution.request);
    const resolvedAt = state2.elapsedSeconds.toFixed(2);
    switch (resolution.outcome.kind) {
      case "succeeded":
        if (resolution.request.kind === "vulnerability") {
          logMageInfo(`cast landed vuln -> ${description} at ${resolvedAt}s`);
          return;
        }
        if (resolution.request.kind === "attack") {
          logMageInfo(`cast landed attack -> ${description} at ${resolvedAt}s`);
          return;
        }
        logMageInfo(`cast completed -> ${description} at ${resolvedAt}s`);
        return;
      case "resisted":
        logMageInfo(`cast resisted -> ${description} at ${resolvedAt}s`);
        return;
      case "fizzled":
        logMageInfo(`cast fizzled -> ${description} at ${resolvedAt}s`);
        return;
      case "missed":
        logMageInfo(`cast missed attack -> ${description} at ${resolvedAt}s`);
        return;
      case "timed_out":
        logMageInfo(`cast timeout -> ${description} at ${resolvedAt}s`);
        return;
      case "interrupted":
        logMageInfo(
          `cast interrupted -> ${description} reason=${resolution.outcome.reason} at ${resolvedAt}s`
        );
        return;
    }
  }
  function isResistMessage(chatEvent, targetName) {
    const message = chatEvent.message.trim().toLowerCase();
    if (!message.endsWith("resists your spell")) {
      return false;
    }
    if (targetName == null) {
      return true;
    }
    const normalizedTargetName = targetName.trim().toLowerCase();
    if (normalizedTargetName.length === 0) {
      return false;
    }
    const expectedMessage = `${normalizedTargetName} resists your spell`;
    const sender = chatEvent.sender?.trim().toLowerCase();
    if (sender == null || sender.length === 0) {
      return message === expectedMessage;
    }
    return sender === normalizedTargetName && message === expectedMessage;
  }
  function isVulnerabilityLandingMessage(request, chatEvent, targetName) {
    if (targetName == null || request.spellName == null) {
      return false;
    }
    const message = normalizeChatMessage(chatEvent.message);
    const expectedPrefix = `you cast ${normalizeChatMessage(request.spellName)} on ${normalizeChatMessage(targetName)}`;
    return message.startsWith(expectedPrefix);
  }
  function isAttackLandingMessage(request, chatEvent, targetName) {
    logMageInfo(
      `checking attack landing -> message="${chatEvent.message}" targetName="${targetName}" spellName="${request.spellName}"`
    );
    if (targetName == null || request.spellName == null) {
      return false;
    }
    const message = normalizeChatMessage(chatEvent.message);
    const spellName = normalizeChatMessage(request.spellName);
    const normalizedTargetName = normalizeChatMessage(targetName);
    if (message.startsWith("you ") && message.includes(` ${normalizedTargetName} `) && message.includes(` with ${spellName}.`)) {
      return true;
    }
    return message.startsWith(`with ${spellName} you drain `) && message.endsWith(` from ${normalizedTargetName}.`);
  }
  function isAttackBlockedMessage(chatEvent, targetName) {
    if (targetName == null) {
      return false;
    }
    const message = normalizeChatMessage(chatEvent.message);
    const normalizedTargetName = normalizeChatMessage(targetName);
    return message === `the lifestone's magic protects ${normalizedTargetName} from the attack!`;
  }
  function normalizeChatMessage(message) {
    return message.trim().toLowerCase();
  }
  function normalizeCastName(name) {
    if (name == null) {
      return null;
    }
    const trimmed = name.trim();
    return trimmed.length === 0 ? null : trimmed;
  }
  function createAttackRaySnapshot(from, to) {
    if (!isMeaningfulAttackRay(from, to)) {
      return null;
    }
    return {
      from: cloneWorldPosition(from),
      to: cloneWorldPosition(to)
    };
  }
  function isSimilarAttackRay(left, right) {
    if (left.from.landblockId !== right.from.landblockId || left.to.landblockId !== right.to.landblockId) {
      return false;
    }
    const leftVector = attackVectorBetween(left.from, left.to);
    const rightVector = attackVectorBetween(right.from, right.to);
    if (leftVector == null || rightVector == null) {
      return false;
    }
    const leftDistance = vectorLength(leftVector);
    const rightDistance = vectorLength(rightVector);
    if (attackDistanceBucket(leftDistance) !== attackDistanceBucket(rightDistance)) {
      return false;
    }
    const leftDirection = normalizeVector(leftVector, leftDistance);
    const rightDirection = normalizeVector(rightVector, rightDistance);
    if (leftDirection == null || rightDirection == null) {
      return false;
    }
    const dotProduct = leftDirection.x * rightDirection.x + leftDirection.y * rightDirection.y + leftDirection.z * rightDirection.z;
    return dotProduct >= 0.995;
  }
  function attackVectorBetween(from, to) {
    if (from.landblockId !== to.landblockId) {
      return null;
    }
    return {
      x: to.coords.x - from.coords.x,
      y: to.coords.y - from.coords.y,
      z: to.coords.z - from.coords.z
    };
  }
  function vectorLength(vector) {
    return Math.sqrt(
      vector.x * vector.x + vector.y * vector.y + vector.z * vector.z
    );
  }
  function normalizeVector(vector, length) {
    if (length === 0) {
      return null;
    }
    return {
      x: vector.x / length,
      y: vector.y / length,
      z: vector.z / length
    };
  }
  function attackDistanceBucket(distance) {
    return Math.floor(distance / 2);
  }
  function cloneWorldPosition(position) {
    return {
      landblockId: position.landblockId,
      coords: {
        x: position.coords.x,
        y: position.coords.y,
        z: position.coords.z
      },
      ...position.rotation == null ? {} : {
        rotation: {
          w: position.rotation.w,
          x: position.rotation.x,
          y: position.rotation.y,
          z: position.rotation.z
        }
      }
    };
  }
  function isMeaningfulAttackRay(from, to) {
    return attackVectorBetween(from, to) != null;
  }
  function describeSpellcastRequest(request) {
    return `${request.kind}:${request.spellId}${request.damageType == null ? "" : `:${request.damageType}`}${request.targetGuid == null ? "" : `:${request.targetGuid}`}`;
  }
  function describeHealingKitUse(request) {
    return `${request.targetGuid}${request.targetName == null ? "" : `:${request.targetName}`}:${request.kitGuid}`;
  }
  function clearHealingKitUse(state2) {
    state2.healingKitPolicy.pendingUse = null;
  }
  function isHealingKitFailureMessage(chatEvent, targetName) {
    if (!isOwnHealingChatSender(chatEvent)) {
      return false;
    }
    const message = normalizeChatMessage(chatEvent.message);
    if (targetName == null) {
      return message.startsWith("you fail to heal ") || message.endsWith(" fails to heal you.");
    }
    const normalizedTargetName = normalizeChatMessage(targetName);
    return message === `you fail to heal ${normalizedTargetName}.` || message.endsWith(" fails to heal you.") && message.includes(normalizedTargetName);
  }
  function isHealingKitSuccessMessage(chatEvent, targetName) {
    if (!isOwnHealingChatSender(chatEvent)) {
      return false;
    }
    const message = normalizeChatMessage(chatEvent.message);
    if (targetName == null) {
      return message.startsWith("you heal ") || message.includes(" heals you for ");
    }
    const normalizedTargetName = normalizeChatMessage(targetName);
    return message.startsWith(`you heal ${normalizedTargetName} for `) || message.includes(` ${normalizedTargetName} `) && message.includes(" heals you for ");
  }
  function isOwnHealingChatSender(chatEvent) {
    const sender = normalizeCastName(chatEvent.sender?.trim() ?? null);
    if (sender == null) {
      return true;
    }
    const selfName = normalizeCastName(HB.self()?.name?.trim() ?? null);
    if (selfName == null) {
      return true;
    }
    return sender.toLowerCase() === selfName.toLowerCase();
  }

  // src/combat.ts
  function collectMonsterCandidates(self, partyLeader, maxAttackRange, maxAggroDistance) {
    const searchRange = Math.min(maxAggroDistance, maxAttackRange);
    const monsters = HB.entities({
      maxDistance: searchRange,
      category: "monster"
    }).filter(isAttackCandidate);
    return monsters.map((monster) => ({
      guid: monster.guid,
      weenieId: monster.wcid,
      position: monster.position,
      distanceToSelf: HB.distance(self.guid, monster.guid),
      distanceToParty: partyLeader ? HB.distance(partyLeader.guid, monster.guid) : 0
    })).filter(
      (candidate) => isMonsterCandidateInCombatRange(
        candidate,
        maxAttackRange,
        maxAggroDistance
      )
    );
  }
  function maybeRestoreMana(state2, self, spells) {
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
          preferredSpellIds: state2.config.preferredSpellIds
        },
        HB.distance
      );
      if (manaSpell && castSpell(state2, manaSpell, self.guid)) {
        return true;
      }
    }
    return false;
  }
  function maybeRestoreStamina(state2, self, spells) {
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
        preferredSpellIds: state2.config.preferredSpellIds
      },
      HB.distance
    );
    if (revitalizeSpell) {
      return castSpell(state2, revitalizeSpell, self.guid);
    }
    return false;
  }
  function maybeRestoreHealth(state2, self, spells, skills) {
    if (ratio(self.health, self.healthMax) >= SELF_HEALTH_THRESHOLD) {
      return false;
    }
    if (isSkillUsable(skills.get("healing")) && hasRecentHealingKitSuccess(state2, self.guid)) {
      return true;
    }
    if (isSkillUsable(skills.get("healing")) && useHealingKitOnTarget(state2, self.guid)) {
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
        preferredSpellIds: state2.config.preferredSpellIds
      },
      HB.distance
    );
    if (revitalizeSpell) {
      return castSpell(state2, revitalizeSpell, self.guid);
    }
    const transferSpell = chooseBestSpell(
      spells,
      {
        school: "life",
        type: "stamina-to-health",
        targetKind: "self",
        targetGuid: self.guid,
        selfGuid: self.guid,
        preferredSpellIds: state2.config.preferredSpellIds
      },
      HB.distance
    );
    if (transferSpell && castSpell(state2, transferSpell, self.guid)) {
      return true;
    }
    return false;
  }
  function maybeHealPartyMember(state2, self, spells, skills) {
    const healTargetGuid = choosePartyHealTarget(self);
    if (healTargetGuid == null) {
      return false;
    }
    if (isSkillUsable(skills.get("healing")) && hasRecentHealingKitSuccess(state2, healTargetGuid)) {
      return true;
    }
    if (isSkillUsable(skills.get("healing")) && useHealingKitOnTarget(state2, healTargetGuid)) {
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
        preferredSpellIds: state2.config.preferredSpellIds
      },
      HB.distance
    );
    if (healSpell && castSpell(state2, healSpell, healTargetGuid)) {
      return true;
    }
    return false;
  }
  function maybeRevitalizePartyMember(state2, self, spells) {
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
        preferredSpellIds: state2.config.preferredSpellIds
      },
      HB.distance
    );
    if (revitalizeSpell && castSpell(state2, revitalizeSpell, revitalizationTargetGuid)) {
      return true;
    }
    return false;
  }
  function maybeCastAttackSpell(state2, self, data, spells, skills, target) {
    const warAttackSpells = knownAttackSpells(spells, "war");
    const voidAttackSpells = knownAttackSpells(spells, "void");
    const creatureType = resolveFallbackCreatureType(data, target);
    const weakness = assessTargetWeakness(data, target.weenieId, creatureType);
    const preferredDamageTypes = weakness.preferredDamageTypes;
    const avoidDamageTypes = weakness.immuneDamageTypes;
    const vulnerabilityPolicy = vulnerabilityPolicyForTarget(state2, target.guid);
    logMageInfo(
      `combat decision -> target=${describeAttackTarget(target)} war=${warAttackSpells.length} void=${voidAttackSpells.length} life=${isSkillUsable(skills.get("life")) ? "yes" : "no"} failedVulnAttempts=${vulnerabilityPolicy.failedVulnAttemptCount} preferred=${preferredDamageTypes.join(",")}${avoidDamageTypes.length > 0 ? ` immune=${avoidDamageTypes.join(",")}` : ""}`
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
          preferredSpellIds: state2.config.preferredSpellIds,
          preferredDamageTypes,
          avoidDamageTypes
        },
        HB.distance
      );
      if (warSpell != null) {
        logMageInfo(
          `war choice -> ${describeSpell(warSpell)} for ${describeAttackTarget(target)}`
        );
        if (!weakness.nonProjectileMagicImmune && isSkillUsable(skills.get("life")) && warSpell.damageType != null && vulnerabilityPolicy.failedVulnAttemptCount < MAX_VULN_ATTEMPTS_PER_TARGET) {
          const vulnSpell = chooseBestSpell(
            spells,
            {
              school: "life",
              type: "vuln",
              targetKind: "other",
              targetGuid: target.guid,
              selfGuid: self.guid,
              preferredSpellIds: state2.config.preferredSpellIds,
              exactDamageType: warSpell.damageType
            },
            HB.distance
          );
          if (vulnSpell != null && !vulnerabilityPolicy.recentlySucceeded) {
            logMageInfo(
              `vuln choice -> ${describeSpell(vulnSpell)} for ${describeAttackTarget(target)} (attempt ${vulnerabilityPolicy.failedVulnAttemptCount + 1}/${MAX_VULN_ATTEMPTS_PER_TARGET})`
            );
            if (castSpell(state2, vulnSpell, target.guid)) {
              return true;
            }
            logMageInfo(
              `vuln cast rejected -> ${describeSpell(vulnSpell)} for ${describeAttackTarget(target)}`
            );
            return false;
          }
          logMageInfo(
            `vuln skipped -> target=${describeAttackTarget(target)} failedAttempts=${vulnerabilityPolicy.failedVulnAttemptCount} recent=${String(vulnerabilityPolicy.recentlySucceeded)}`
          );
        }
        logMageInfo(
          `attack cast -> ${describeSpell(warSpell)} for ${describeAttackTarget(target)}`
        );
        return castSpell(state2, warSpell, target.guid);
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
          preferredSpellIds: state2.config.preferredSpellIds,
          avoidDamageTypes
        },
        HB.distance
      );
      if (voidSpell) {
        logMageInfo(
          `void attack cast -> ${describeSpell(voidSpell)} for ${describeAttackTarget(target)}`
        );
        return castSpell(state2, voidSpell, target.guid);
      }
    }
    return false;
  }
  function resolveFallbackCreatureType(data, target) {
    if (data.weaknesses == null) {
      return null;
    }
    if (target.weenieId != null && data.weaknesses.wcids[String(target.weenieId)] != null) {
      return null;
    }
    const detail = HB.entity(target.guid, true);
    const raw = detail?.properties?.ints?.CreatureType;
    return typeof raw === "number" && Number.isInteger(raw) && raw > 0 ? raw : null;
  }
  function describeSpell(spell) {
    return `${spell.school}:${spell.type}:${spell.spellId}${spell.damageType == null ? "" : `:${spell.damageType}`}`;
  }
  function describeAttackTarget(target) {
    return `${target.guid}${target.weenieId == null ? "" : `:${target.weenieId}`}${target.reason == null ? "" : `:${target.reason}`}`;
  }

  // src/engine.ts
  function runMage(state2) {
    const self = HB.self();
    const data = state2.data;
    if (self == null || !self.guid || data == null) {
      return;
    }
    const spellbook = currentSpellbook();
    const skills = currentSkills();
    const spells = availableSpells(data, spellbook, skills);
    const warAttackSpells = knownAttackSpells(spells, "war");
    const voidAttackSpells = knownAttackSpells(spells, "void");
    const attackRange = maxSpellRange([...warAttackSpells, ...voidAttackSpells]) ?? 0;
    if (clearNonMageInteraction(state2, self)) {
      return;
    }
    const party = currentFellowship();
    const partyLeader = partyLeaderMember(party);
    const separation = updatePartySeparation(
      state2.partySeparationLatched,
      partyLeader == null ? null : HB.distance(self.guid, partyLeader.guid),
      state2.maxPartyDistance
    );
    state2.partySeparationLatched = separation.nextLatched;
    if (partyLeader != null && separation.shouldFollow) {
      if (spellcastBlocksPlanning(state2)) {
        logMageInfo(
          `follow override -> interrupting spellcast for leader ${partyLeader.guid}`
        );
        interruptSpellcast(state2, "follow_override");
        if (self.busy != null) {
          HB.stopCombat();
          HB.stopMovement();
        }
      }
      followPartyLeader(state2, self, partyLeader);
      return;
    }
    let bypassBusy = false;
    if (spellcastBlocksPlanning(state2)) {
      if (self.busy === "spell-cast") {
        observeSpellCastBusy(state2);
      }
      if (resolveSpellcastFromTimeout(state2)) {
        bypassBusy = true;
        if (self.busy != null) {
          HB.stopCombat();
          HB.stopMovement();
        }
      } else if (self.busy == null) {
        resolveSpellcastFromIdle(state2);
        if (spellcastBlocksPlanning(state2)) {
          return;
        }
      } else {
        return;
      }
    }
    if (healingKitUseBlocksPlanning(state2)) {
      if (!resolveHealingKitUseFromTimeout(state2)) {
        return;
      }
    }
    if (self.busy != null && !bypassBusy) {
      return;
    }
    if (maybeRestoreHealth(state2, self, spells, skills)) {
      return;
    }
    if (maybeRestoreStamina(state2, self, spells)) {
      return;
    }
    if (maybeRestoreMana(state2, self, spells)) {
      return;
    }
    if (maybeHealPartyMember(state2, self, spells, skills)) {
      return;
    }
    if (maybeRevitalizePartyMember(state2, self, spells)) {
      return;
    }
    let target = null;
    const activeCombatTarget = resolveCombatTarget(
      state2,
      self,
      partyLeader,
      attackRange
    );
    if (activeCombatTarget != null) {
      target = {
        guid: activeCombatTarget.guid,
        reason: "combat-target",
        weenieId: activeCombatTarget.wcid
      };
      logMageInfo(`combat target resolved -> ${describeAttackTarget2(target)}`);
    } else {
      const candidates = collectMonsterCandidates(
        self,
        partyLeader,
        attackRange,
        state2.maxAggroDistance
      );
      const availableCandidates = candidates.filter(
        (candidate) => !hasRecentMissedAttack(state2, self, candidate)
      );
      const selection = selectAttackTarget(
        availableCandidates,
        partyLeader != null
      );
      if (selection.target != null) {
        setCombatTarget(state2, selection.target.guid);
        target = selection.target;
        const preferredTarget = `${selection.target.guid}${selection.target.weenieId == null ? "" : `:${selection.target.weenieId}`}`;
        logMageInfo(
          `attack target -> ${preferredTarget} (${selection.target.reason}); candidates=${candidates.length}`
        );
      } else if (candidates.length > 0) {
        if (availableCandidates.length === 0) {
          logMageInfo(
            `combat scan -> ${candidates.length} candidates but all recently missed`
          );
        }
        logMageInfo(
          `combat scan -> ${candidates.length} candidates but no target selected`
        );
      }
    }
    if (target != null && isFollowingTarget(self)) {
      logMageInfo(`follow -> combat-target ${target.guid}`);
      HB.stopMovement();
      return;
    }
    if (target != null) {
      if (maybeCastAttackSpell(state2, self, data, spells, skills, target)) {
        return;
      }
      return;
    }
    if (partyLeader != null) {
      followPartyLeader(state2, self, partyLeader);
    }
  }
  function describeAttackTarget2(target) {
    return `${target.guid}${target.weenieId == null ? "" : `:${target.weenieId}`}:${target.reason}`;
  }

  // src/runtime-config.ts
  function loadMageConfig(data) {
    const rawConfig = HB.loadConfig();
    if (rawConfig == null) {
      HB.print(`No mage config found. Using default spells.`, "warn");
    }
    return normalizeMageConfig(rawConfig, data);
  }
  function normalizeMageConfig(rawConfig, data) {
    if (rawConfig == null || typeof rawConfig !== "object" || Array.isArray(rawConfig)) {
      return {
        preferredSpellIds: [],
        bannedSpellIds: []
      };
    }
    const config = rawConfig;
    return {
      preferredSpellIds: normalizePreferredSpells(config.preferredSpells, data),
      bannedSpellIds: normalizePreferredSpells(config.bannedSpells, data)
    };
  }
  function normalizePreferredSpells(value, data) {
    if (!Array.isArray(value)) {
      return [];
    }
    const preferredSpellIds = [];
    const seenSpellIds = /* @__PURE__ */ new Set();
    for (const entry of value) {
      const preferredSpellId = resolvePreferredSpellId(entry, data);
      if (preferredSpellId == null || seenSpellIds.has(preferredSpellId)) {
        continue;
      }
      seenSpellIds.add(preferredSpellId);
      preferredSpellIds.push(preferredSpellId);
    }
    return preferredSpellIds;
  }
  function resolvePreferredSpellId(entry, data) {
    if (typeof entry === "number" && Number.isInteger(entry) && entry > 0) {
      return entry;
    }
    if (typeof entry !== "string") {
      return null;
    }
    const preferredSpellKey = entry.trim();
    if (preferredSpellKey.length === 0 || data == null) {
      return null;
    }
    const spell = data.spells[preferredSpellKey];
    return spell?.spellId ?? null;
  }

  // src/runtime-data.ts
  var CREATURE_WEAKNESSES_FILENAME = "creature-weaknesses.json";
  var CREATURE_WEAKNESSES_SCHEMA_VERSION = 1;
  var SELF_TARGETED_FLAG = 8;
  var MAX_SPELL_RANGE_OUTDOORS = 75;
  var HEAL_CATEGORY_IDS = /* @__PURE__ */ new Set([79]);
  var REVITALIZE_CATEGORY_IDS = /* @__PURE__ */ new Set([81]);
  var RESOURCE_TRANSFER_CATEGORY_IDS = /* @__PURE__ */ new Set([87, 88, 89, 90, 91, 92]);
  var ATTACK_CATEGORY_DAMAGE_TYPES = /* @__PURE__ */ new Map([
    [117, "acid"],
    [118, "bludgeon"],
    [119, "cold"],
    [120, "lightning"],
    [121, "fire"],
    [122, "pierce"],
    [123, "slash"],
    [640, "void"]
  ]);
  var VULN_CATEGORY_DAMAGE_TYPES = /* @__PURE__ */ new Map([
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
    [406, "pierce"]
  ]);
  var VALID_ELEMENTS = /* @__PURE__ */ new Set([
    "acid",
    "bludgeon",
    "cold",
    "electric",
    "fire",
    "pierce",
    "slash"
  ]);
  var VALID_NETHER = /* @__PURE__ */ new Set(["weak", "resist", "immune"]);
  var VALID_FLAGS = /* @__PURE__ */ new Set([
    "ignoreMagicArmor",
    "ignoreMagicResist",
    "nonProjectileMagicImmune"
  ]);
  function loadMageDataWithStatus() {
    let rawSpells;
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
      hasWeaknesses: weaknesses != null
    };
  }
  function buildSpellsFromLiveCatalog(definitions) {
    const output = {};
    const usedKeys = /* @__PURE__ */ new Set();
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
  function classifySpellDefinition(spell) {
    const school = classifySchool(spell.school);
    if (school == null) {
      return null;
    }
    const targetKind = classifyTargetKind(spell);
    const damageType = classifyDamageType(spell.category);
    const spellType = classifySpellType(
      spell.category,
      spell.description,
      school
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
      targetKind
    };
  }
  function normalizeCreatureWeaknesses(raw) {
    if (!isRecord(raw)) {
      return null;
    }
    if (raw.schemaVersion !== CREATURE_WEAKNESSES_SCHEMA_VERSION || !Array.isArray(raw.profiles) || !isRecord(raw.types) || !isRecord(raw.wcids)) {
      return null;
    }
    const profiles = [];
    for (const entry of raw.profiles) {
      const profile = normalizeProfile(entry);
      if (profile == null) {
        return null;
      }
      profiles.push(profile);
    }
    const types = {};
    for (const [key, entry] of Object.entries(raw.types)) {
      const normalized = normalizeTypeFallback(entry, profiles.length);
      if (normalized == null) {
        return null;
      }
      types[key] = normalized;
    }
    const wcids = {};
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
      wcids
    };
  }
  function filterMageDataSpells(data, bannedSpellIds) {
    if (data == null || bannedSpellIds.length === 0) {
      return data;
    }
    const bannedSpellIdSet = new Set(bannedSpellIds);
    if (bannedSpellIdSet.size === 0) {
      return data;
    }
    const filteredSpells = Object.fromEntries(
      Object.entries(data.spells).filter(
        ([, spell]) => !bannedSpellIdSet.has(spell.spellId)
      )
    );
    if (Object.keys(filteredSpells).length === Object.keys(data.spells).length) {
      return data;
    }
    return {
      ...data,
      spells: filteredSpells
    };
  }
  function classifySchool(rawSchool) {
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
  function classifyTargetKind(spell) {
    if (spell.castingRoute === "self-target" || (spell.bitfield & SELF_TARGETED_FLAG) !== 0 || spell.name.includes(" Self")) {
      return "self";
    }
    return "other";
  }
  function classifySpellType(category, description, school) {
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
  function classifyResourceTransferSpellType(category, description) {
    const source = resourceTransferSourceForCategory(category);
    if (source == null) {
      return null;
    }
    const destination = resourceTransferDestinationForDescription(description) ?? source;
    return `${source}-to-${destination}`;
  }
  function resourceTransferSourceForCategory(category) {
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
  function resourceTransferDestinationForDescription(description) {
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
  function classifyDamageType(category) {
    return ATTACK_CATEGORY_DAMAGE_TYPES.get(category) ?? VULN_CATEGORY_DAMAGE_TYPES.get(category) ?? null;
  }
  function finalSpellRange(spell) {
    const range = Math.min(
      spell.baseRangeConstant + spell.power * spell.baseRangeMod,
      MAX_SPELL_RANGE_OUTDOORS
    );
    if (range <= 0) {
      return null;
    }
    return Math.round(range * 100) / 100;
  }
  function spellKeyFromName(name, spellId, usedKeys) {
    const normalizedName = name.toLowerCase().trim().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
    const baseKey = normalizedName || `spell-${spellId}`;
    return usedKeys.has(baseKey) ? `${baseKey}-${spellId}` : baseKey;
  }
  function normalizeProfile(value) {
    if (!isRecord(value) || !Array.isArray(value.tiers)) {
      return null;
    }
    const tiers = [];
    for (const tier of value.tiers) {
      if (!Array.isArray(tier) || !tier.every(isArtifactDamageElement)) {
        return null;
      }
      tiers.push(tier);
    }
    let immune;
    if (value.immune !== void 0) {
      if (!Array.isArray(value.immune) || !value.immune.every(isArtifactDamageElement)) {
        return null;
      }
      immune = value.immune;
    }
    return immune == null ? { tiers } : { tiers, immune };
  }
  function normalizeTypeFallback(value, profileCount) {
    if (!isRecord(value) || typeof value.name !== "string" || !isProfileIndex(value.magic, profileCount)) {
      return null;
    }
    if (value.phys !== void 0 && !isProfileIndex(value.phys, profileCount)) {
      return null;
    }
    return value.phys === void 0 ? { name: value.name, magic: value.magic } : { name: value.name, magic: value.magic, phys: value.phys };
  }
  function normalizeWcidEntry(value, profileCount) {
    if (!isRecord(value) || !isProfileIndex(value.magic, profileCount)) {
      return null;
    }
    if (value.ct !== void 0 && (typeof value.ct !== "number" || !Number.isInteger(value.ct))) {
      return null;
    }
    if (value.phys !== void 0 && !isProfileIndex(value.phys, profileCount)) {
      return null;
    }
    if (value.nether !== void 0 && (typeof value.nether !== "string" || !VALID_NETHER.has(value.nether))) {
      return null;
    }
    if (value.flags !== void 0 && (!Array.isArray(value.flags) || !value.flags.every(
      (flag) => typeof flag === "string" && VALID_FLAGS.has(flag)
    ))) {
      return null;
    }
    const entry = { magic: value.magic };
    if (value.ct !== void 0) {
      entry.ct = value.ct;
    }
    if (value.phys !== void 0) {
      entry.phys = value.phys;
    }
    if (value.nether !== void 0) {
      entry.nether = value.nether;
    }
    if (value.flags !== void 0) {
      entry.flags = value.flags;
    }
    return entry;
  }
  function isProfileIndex(value, profileCount) {
    return typeof value === "number" && Number.isInteger(value) && value >= 0 && value < profileCount;
  }
  function isArtifactDamageElement(value) {
    return typeof value === "string" && VALID_ELEMENTS.has(value);
  }
  function isRecord(value) {
    return value != null && typeof value === "object" && !Array.isArray(value);
  }

  // src/state.ts
  function createInitialState() {
    return {
      data: null,
      config: {
        preferredSpellIds: [],
        bannedSpellIds: []
      },
      elapsedSeconds: 0,
      combatTargetGuid: null,
      spellcast: { phase: "idle" },
      partySeparationLatched: false,
      maxPartyDistance: MAX_PARTY_DISTANCE,
      maxAggroDistance: MAX_AGGRO_DISTANCE,
      actionTimes: /* @__PURE__ */ new Map(),
      attackPolicy: {
        lastMissedAttackByTarget: /* @__PURE__ */ new Map()
      },
      healingKitPolicy: {
        pendingUse: null,
        lastSuccessfulUseAtByTarget: /* @__PURE__ */ new Map()
      },
      vulnerabilityPolicy: {
        failedVulnAttemptsByTarget: /* @__PURE__ */ new Map(),
        lastSuccessfulVulnAtByTarget: /* @__PURE__ */ new Map()
      }
    };
  }
  function resetState(state2) {
    state2.elapsedSeconds = 0;
    state2.combatTargetGuid = null;
    state2.spellcast = { phase: "idle" };
    state2.partySeparationLatched = false;
    state2.maxPartyDistance = MAX_PARTY_DISTANCE;
    state2.maxAggroDistance = MAX_AGGRO_DISTANCE;
    state2.actionTimes.clear();
    state2.attackPolicy.lastMissedAttackByTarget.clear();
    state2.healingKitPolicy.pendingUse = null;
    state2.healingKitPolicy.lastSuccessfulUseAtByTarget.clear();
    state2.vulnerabilityPolicy.failedVulnAttemptsByTarget.clear();
    state2.vulnerabilityPolicy.lastSuccessfulVulnAtByTarget.clear();
  }

  // src/index.ts
  var state = createInitialState();
  function parsePositiveNumberArg(args, flagName) {
    const prefix = `${flagName}=`;
    const token = args.trim().split(/\s+/).find((candidate) => candidate.startsWith(prefix));
    if (token == null) {
      return null;
    }
    const parsed = Number(token.slice(prefix.length));
    return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
  }
  function handleMessageEvent(message, sender, sourceLabel) {
    const spellcastRequest = currentSpellcastRequest(state);
    const pendingTargetName = spellcastRequest?.targetName ?? (spellcastRequest?.targetGuid == null ? null : entitySummary(HB.entity(spellcastRequest.targetGuid))?.name?.trim() ?? null);
    logMageInfo(
      `${sourceLabel} received: message="${message}" pendingTargetName="${pendingTargetName}"`
    );
    if (resolveHealingKitUseFromChatMessage(
      state,
      { sender, message },
      pendingTargetName
    ) || resolveSpellcastFromChatMessage(
      state,
      { sender, message },
      pendingTargetName
    )) {
      runMage(state);
    }
  }
  function handleApiEvent(apiEvent) {
    const kind = typeof apiEvent.kind === "string" ? apiEvent.kind : "";
    switch (kind) {
      case "chat":
      case "tell":
      case "channel-message": {
        const message = typeof apiEvent.message === "string" ? apiEvent.message : "";
        const speaker = apiEvent.speaker;
        const sender = typeof speaker?.name === "string" ? speaker.name : null;
        handleMessageEvent(message, sender, kind);
        return;
      }
      case "combat-feedback": {
        const detail = apiEvent.detail;
        if (detail != null && resolveSpellcastFromCombatFeedback(state, detail)) {
          runMage(state);
        }
        return;
      }
      case "teleport-started": {
        cancelCombatPlanning(state);
        return;
      }
      case "error-notice": {
        if (apiEvent.source === "weenie" && resolveSpellcastFromWeenieError(state)) {
          runMage(state);
        }
        return;
      }
      case "busy-state-changed": {
        if (apiEvent.busy === "spell-cast") {
          observeSpellCastBusy(state);
        }
        if (apiEvent.busy == null) {
          resolveSpellcastFromIdle(state);
          runMage(state);
        }
        return;
      }
      case "entity-despawned": {
        const guid = typeof apiEvent.guid === "number" ? apiEvent.guid : null;
        if (guid == null) {
          return;
        }
        if (state.combatTargetGuid === guid) {
          clearCombatTarget(state);
        }
        clearAttackHistory(state, guid);
        clearHealingKitHistory(state, guid);
        clearVulnerabilityAttemptHistory(state, guid);
        return;
      }
      default:
        return;
    }
  }
  HB.onEvent((event) => {
    switch (event.kind) {
      case "started": {
        resetState(state);
        const loadStatus = loadMageDataWithStatus();
        state.config = loadMageConfig(loadStatus.data);
        state.data = filterMageDataSpells(
          loadStatus.data,
          state.config.bannedSpellIds
        );
        state.maxPartyDistance = parsePositiveNumberArg(event.args, "max-party-dist") ?? MAX_PARTY_DISTANCE;
        state.maxAggroDistance = parsePositiveNumberArg(event.args, "aggro-dist") ?? state.maxAggroDistance;
        logMageInfo("started");
        if (state.data == null) {
          HB.print(
            `mage script started without usable live spell definitions (spells=${loadStatus.spellCount}, weaknesses=${loadStatus.hasWeaknesses})`,
            "warn"
          );
        } else {
          const weaknessSummary = loadStatus.hasWeaknesses ? `${Object.keys(state.data.weaknesses?.wcids ?? {}).length} creature weaknesses` : "no creature-weaknesses.json (using neutral damage preference)";
          HB.print(
            `loaded mage data: ${Object.keys(state.data.spells).length} live spells, ${weaknessSummary}`,
            loadStatus.hasWeaknesses ? "info" : "warn"
          );
        }
        runMage(state);
        return;
      }
      case "stopped": {
        resetState(state);
        return;
      }
      case "tick": {
        state.elapsedSeconds += event.elapsed;
        runMage(state);
        return;
      }
      case "api": {
        handleApiEvent(event.event);
        return;
      }
      default:
        return;
    }
  });
})();
