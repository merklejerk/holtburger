export type MageDamageType =
	| "acid"
	| "cold"
	| "direct"
	| "lightning"
	| "fire"
	| "bludgeon"
	| "pierce"
	| "slash"
	| "void";

export type ArtifactDamageElement =
	"acid" | "bludgeon" | "cold" | "electric" | "fire" | "pierce" | "slash";

export type NetherAffinity = "weak" | "resist" | "immune";

export type CombatFlag =
	"ignoreMagicArmor" | "ignoreMagicResist" | "nonProjectileMagicImmune";

export type CreatureDamageProfile = {
	tiers: ArtifactDamageElement[][];
	immune?: ArtifactDamageElement[];
};

export type CreatureTypeFallback = {
	name: string;
	magic: number;
	phys?: number;
};

export type CreatureWcidEntry = {
	ct?: number;
	magic: number;
	phys?: number;
	nether?: NetherAffinity;
	flags?: CombatFlag[];
};

export type CreatureWeaknessesData = {
	schemaVersion: number;
	profiles: CreatureDamageProfile[];
	types: Record<string, CreatureTypeFallback>;
	wcids: Record<string, CreatureWcidEntry>;
};

export type TargetWeaknessAssessment = {
	preferredDamageTypes: MageDamageType[];
	immuneDamageTypes: MageDamageType[];
	nonProjectileMagicImmune: boolean;
};

export type MageSpellSchool = "war" | "life" | "void";
export type MageSpellType =
	| "attack"
	| "heal"
	| "revitalize"
	| "vuln"
	| "health-to-health"
	| "health-to-mana"
	| "health-to-stamina"
	| "mana-to-health"
	| "mana-to-mana"
	| "mana-to-stamina"
	| "stamina-to-mana"
	| "stamina-to-health"
	| "stamina-to-stamina";
export type MageTargetKind = "self" | "other";

export type MageSpellRecord = {
	name?: string;
	spellId: number;
	school: MageSpellSchool;
	type: MageSpellType;
	difficulty: number;
	damageType: MageDamageType | null;
	range: number | null;
	targetKind: MageTargetKind;
};

export type MageData = {
	spells: Record<string, MageSpellRecord>;
	weaknesses: CreatureWeaknessesData | null;
};

export type MageConfig = {
	preferredSpellIds: number[];
	bannedSpellIds: number[];
};

export type MonsterCandidate = {
	guid: Guid;
	weenieId: number | null;
	position: WorldPosition;
	distanceToSelf: number;
	distanceToParty: number;
};

export type AttackTarget = {
	guid: Guid;
	reason: string;
	weenieId: number | null;
};

export type TrainingLevel =
	"Unusable" | "Untrained" | "Trained" | "Specialized";

export type MageSkillName = "Healing" | "LifeMagic" | "WarMagic" | "VoidMagic";

export type FellowshipMember = {
	guid: Guid;
	name: string;
	level: number;
	max_health: number;
	max_stamina: number;
	max_mana: number;
	current_health: number;
	current_stamina: number;
	current_mana: number;
};

export type Fellowship = {
	name: string;
	leader_guid: Guid | null;
	members: FellowshipMember[];
};

export type MageChatMessage = {
	sender: string | null;
	message: string;
};

export type MageCombatFeedback = {
	kind: string;
	ok?: boolean;
	error?: string;
};

export type SkillSnapshot = {
	skillId: number;
	effective: number;
	training: TrainingLevel;
};

export type MageSpellcastKind =
	"attack" | "vulnerability" | "heal" | "revitalize" | "transfer";

export type MageSpellcastRequest = {
	spellName: string | null;
	targetName: string | null;
	spellId: number;
	targetGuid: Guid | null;
	damageType: MageDamageType | null;
	kind: MageSpellcastKind;
	issuedAt: number;
	attackRay: AttackRaySnapshot | null;
};

export type AttackRaySnapshot = {
	from: WorldPosition;
	to: WorldPosition;
};

export type MageSpellcastInterruptionReason =
	"follow_override" | "teleport" | "weenie_error";

export type MageSpellcastOutcome =
	| { kind: "succeeded" }
	| { kind: "resisted" }
	| { kind: "fizzled" }
	| { kind: "missed" }
	| { kind: "timed_out" }
	| {
			kind: "interrupted";
			reason: MageSpellcastInterruptionReason;
	  };

export type MageResolvedSpellcast = {
	request: MageSpellcastRequest;
	outcome: MageSpellcastOutcome;
	resolvedAt: number;
};

export type MageSpellcastState =
	| {
			phase: "idle";
	  }
	| {
			phase: "awaiting_busy";
			request: MageSpellcastRequest;
	  }
	| {
			phase: "active";
			request: MageSpellcastRequest;
			busySince: number;
	  };

export type VulnerabilityPolicyState = {
	failedVulnAttemptsByTarget: Map<Guid, number>;
	lastSuccessfulVulnAtByTarget: Map<Guid, number>;
};

export type AttackPolicyState = {
	lastMissedAttackByTarget: Map<Guid, AttackMissRecord>;
};

export type AttackMissRecord = {
	missedAt: number;
	ray: AttackRaySnapshot;
};

export type HealingKitUseRecord = {
	targetGuid: Guid;
	targetName: string | null;
	kitGuid: Guid;
	issuedAt: number;
};

export type HealingKitPolicyState = {
	pendingUse: HealingKitUseRecord | null;
	lastSuccessfulUseAtByTarget: Map<Guid, number>;
};

export type MageRuntimeState = {
	data: MageData | null;
	config: MageConfig;
	elapsedSeconds: number;
	combatTargetGuid: Guid | null;
	spellcast: MageSpellcastState;
	partySeparationLatched: boolean;
	maxPartyDistance: number;
	maxAggroDistance: number;
	actionTimes: Map<string, number>;
	attackPolicy: AttackPolicyState;
	healingKitPolicy: HealingKitPolicyState;
	vulnerabilityPolicy: VulnerabilityPolicyState;
};

export type PartySeparation = {
	shouldFollow: boolean;
	distance: number | null;
	nextLatched: boolean;
};

export type ChooseSpellOptions = {
	school?: MageSpellSchool;
	type?: MageSpellType;
	targetKind?: MageTargetKind;
	targetGuid?: Guid | null;
	selfGuid: Guid;
	preferredSpellIds?: number[];
	preferredDamageTypes?: MageDamageType[];
	avoidDamageTypes?: MageDamageType[];
	exactDamageType?: MageDamageType | null;
};

export type AttackTargetSelection = {
	target: AttackTarget | null;
	nextCombatTargetGuid: Guid | null;
};
