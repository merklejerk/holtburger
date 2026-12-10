export function ratio(current: number, max: number): number {
	return max > 0 ? current / max : 0;
}

export function isDefeated(entity: EntitySummary | null | undefined): boolean {
	return entity?.isDead === true;
}

/** Shared eligibility for acquiring and retaining the mage's PvE combat targets. */
export function isAttackCandidate(
	entity: EntitySummary | null | undefined,
): boolean {
	return (
		entity != null &&
		entity.category === "monster" &&
		entity.isHostile &&
		!entity.isDead
	);
}
