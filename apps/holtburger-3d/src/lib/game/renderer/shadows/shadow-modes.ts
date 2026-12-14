/** Exhaustive shadow quality choices shared by renderer policy and client preferences. */
export const SHADOW_MODES = ["none", "simple", "entities", "world"] as const;
export type ShadowMode = (typeof SHADOW_MODES)[number];
