import type { WinterPresentationBundle } from "../../assets/decode-winter-presentation-record";
import { SHARED_FRONTEND_TUNING } from "../../frontend-tuning";
import type { FrontendWinterSceneryTuning } from "../../frontend-tuning-contract";
import type { DatAssetId } from "../game-types";
import type {
	AuthoredDynamicSource,
	ResolvedObjectResident,
	ResolvedOutdoorStaticLayerSource,
} from "../resolution/landblock-layer";
import type {
	ResolvedMaterial,
	ResolvedMaterialId,
	ResolvedObjectPresentation,
} from "../resolution/presentation";
import {
	LandblockLayerKind,
	type OutdoorStaticLayerKind,
} from "../runtime/scene-interest";
import type { TerrainGenerationSource } from "../terrain/types";
import {
	isWinterSnowTerrainCode,
	sampleLandblockTerrainCode,
	type WinterTerrainConfig,
} from "./winter-terrain";

/** Retail `CSurface` flags marking alpha-clipped (`BASE1_CLIP_MAP`) or alpha-blended (`ALPHA`) foliage cards. */
const FOLIAGE_SURFACE_FLAG_MASK = 0x04 | 0x100;

/** Minimal raw terrain grid facts needed to classify the ground beneath each outdoor resident. */
export type WinterRawTerrainLookup = Pick<
	TerrainGenerationSource,
	"terrainSamples" | "gridSize" | "tileSize"
>;

/** Foliage and scenery snow controls layered on top of winter snow terrain. */
export type WinterFoliageConfig = FrontendWinterSceneryTuning;

/** Default winter foliage policy: dust leafy foliage and cap Generated rocks on snow terrain. */
export const DEFAULT_WINTER_FOLIAGE_CONFIG: WinterFoliageConfig =
	SHARED_FRONTEND_TUNING.rendering.winter.scenery;

/** Whether two winter foliage configurations are structurally equal. */
export function winterFoliageConfigsEqual(
	a: WinterFoliageConfig,
	b: WinterFoliageConfig,
): boolean {
	return (
		a.frostFoliage === b.frostFoliage &&
		a.frostRocks === b.frostRocks &&
		a.frostCoverage === b.frostCoverage &&
		a.foliageDesaturation === b.foliageDesaturation
	);
}

/** Result of projecting one outdoor static layer for winter presentation. */
export interface WinterSceneryProjectionResult {
	/** Projected source, reusing the input reference when no resident changed. */
	readonly source: ResolvedOutdoorStaticLayerSource;
	/** Whether any resident was hidden or re-shaded relative to the input source. */
	readonly changed: boolean;
}

/**
 * Pure non-destructive projection of an outdoor static layer for winter presentation.
 *
 * - `Buildings` layers are never modified.
 * - Only residents standing on snow-mapped terrain (permanent snow/ice or terrain codes remapped
 *   to snow by `terrainConfig`) are affected; trees and ground cover on bare `forestfloor`,
 *   `LushGrass`, swamp, sand, or rock remain untouched.
 * - `Generated` layers hide non-colliding summer ground cover (`bundle.hideInGenerated`), frost
 *   leafy trees/shrubs (`bundle.frostTextureIds`) when `foliageConfig.frostFoliage` is true, and
 *   apply upward-normal snow caps to opaque scenery when `foliageConfig.frostRocks` is true.
 * - `Objects` layers apply foliage frosting on snow terrain, and never hide non-colliding explicit
 *   town props or snow-cap opaque town structures.
 * - `dynamicSources` (animated/scripted outdoor trees such as swaying canopies) keep their
 *   authored behavior and receive foliage frost on snow terrain when `foliageConfig.frostFoliage`
 *   is true.
 */
export function projectWinterOutdoorStaticLayer(
	source: ResolvedOutdoorStaticLayerSource,
	layer: OutdoorStaticLayerKind,
	rawTerrain: WinterRawTerrainLookup | null,
	terrainConfig: WinterTerrainConfig,
	bundle: WinterPresentationBundle | null,
	foliageConfig: WinterFoliageConfig = DEFAULT_WINTER_FOLIAGE_CONFIG,
): WinterSceneryProjectionResult {
	if (
		bundle === null ||
		rawTerrain === null ||
		layer === LandblockLayerKind.Buildings
	) {
		return { source, changed: false };
	}
	if (
		source.staticResidents.length === 0 &&
		source.dynamicSources.length === 0
	) {
		return { source, changed: false };
	}

	const canHideNonColliders = layer === LandblockLayerKind.Generated;
	const canCapRocks = layer === LandblockLayerKind.Generated;
	let staticChanged = false;
	const nextResidents: ResolvedObjectResident[] = [];
	const projectedPresentations = new Map<
		ResolvedObjectPresentation,
		Map<number, ResolvedObjectPresentation>
	>();

	const clampedCoverage = Math.max(0, Math.min(1, foliageConfig.frostCoverage));
	const clampedDesaturation = Math.max(
		0,
		Math.min(1, foliageConfig.foliageDesaturation),
	);
	const foliageFrostStrength = foliageConfig.frostFoliage ? clampedCoverage : 0;
	const rockSnowStrength =
		canCapRocks && foliageConfig.frostRocks ? clampedCoverage : 0;

	for (const resident of source.staticResidents) {
		const rawSetupId = resident.setupId;
		const setupId =
			rawSetupId === null ? null : (rawSetupId.toLowerCase() as DatAssetId);
		const shouldConsiderHide =
			canHideNonColliders &&
			setupId !== null &&
			bundle.hideInGenerated.has(setupId);
		const isAuthoredSnowy =
			setupId !== null && bundle.snowySetupIds.has(setupId);
		const residentFoliageStrength =
			!shouldConsiderHide && !isAuthoredSnowy && bundle.frostTextureIds.size > 0
				? foliageFrostStrength
				: 0;
		const residentSurfaceStrength =
			!shouldConsiderHide && !isAuthoredSnowy ? rockSnowStrength : 0;
		if (
			!shouldConsiderHide &&
			residentFoliageStrength === 0 &&
			residentSurfaceStrength === 0
		) {
			nextResidents.push(resident);
			continue;
		}

		const m = resident.placement.localTransform;
		const terrainCode = sampleLandblockTerrainCode(
			rawTerrain.terrainSamples,
			m.m41,
			m.m43,
			rawTerrain.gridSize,
			rawTerrain.tileSize,
		);
		if (
			terrainCode === null ||
			!isWinterSnowTerrainCode(terrainCode, terrainConfig)
		) {
			nextResidents.push(resident);
			continue;
		}

		if (shouldConsiderHide) {
			staticChanged = true;
			continue;
		}

		const projected = winterShadedPresentationFor(
			resident.presentation,
			residentFoliageStrength,
			clampedDesaturation,
			residentSurfaceStrength,
			bundle.frostTextureIds,
			projectedPresentations,
		);
		if (projected !== resident.presentation) {
			nextResidents.push({
				...resident,
				presentation: projected,
			});
			staticChanged = true;
			continue;
		}

		nextResidents.push(resident);
	}

	let dynamicChanged = false;
	let nextDynamicSources: readonly AuthoredDynamicSource[] =
		source.dynamicSources;
	if (
		foliageFrostStrength > 0 &&
		bundle.frostTextureIds.size > 0 &&
		source.dynamicSources.length > 0
	) {
		const projectedDynamics: AuthoredDynamicSource[] = [];
		for (const dynamicSource of source.dynamicSources) {
			const setupId = dynamicSource.setupId.toLowerCase() as DatAssetId;
			if (bundle.snowySetupIds.has(setupId)) {
				projectedDynamics.push(dynamicSource);
				continue;
			}
			const m = dynamicSource.placement.localTransform;
			const terrainCode = sampleLandblockTerrainCode(
				rawTerrain.terrainSamples,
				m.m41,
				m.m43,
				rawTerrain.gridSize,
				rawTerrain.tileSize,
			);
			if (
				terrainCode === null ||
				!isWinterSnowTerrainCode(terrainCode, terrainConfig)
			) {
				projectedDynamics.push(dynamicSource);
				continue;
			}
			const frosted = winterShadedPresentationFor(
				dynamicSource.presentation,
				foliageFrostStrength,
				clampedDesaturation,
				0,
				bundle.frostTextureIds,
				projectedPresentations,
			);
			if (frosted === dynamicSource.presentation) {
				projectedDynamics.push(dynamicSource);
				continue;
			}
			projectedDynamics.push({
				...dynamicSource,
				presentation: frosted,
			});
			dynamicChanged = true;
		}
		if (dynamicChanged) {
			nextDynamicSources = projectedDynamics;
		}
	}

	if (!staticChanged && !dynamicChanged) {
		return { source, changed: false };
	}
	return {
		source: {
			...source,
			staticResidents: staticChanged ? nextResidents : source.staticResidents,
			dynamicSources: nextDynamicSources,
		},
		changed: true,
	};
}

/** Whether two authored dynamic-source lists carry the exact same visual presentations. */
export function authoredDynamicSourcesProjectionEqual(
	a: readonly AuthoredDynamicSource[],
	b: readonly AuthoredDynamicSource[],
): boolean {
	if (a === b) return true;
	if (a.length !== b.length) return false;
	for (let i = 0; i < a.length; i += 1) {
		const da = a[i];
		const db = b[i];
		if (da === undefined || db === undefined) return false;
		if (da === db) continue;
		if (
			da.setupId !== db.setupId ||
			da.presentation.id !== db.presentation.id
		) {
			return false;
		}
	}
	return true;
}

/**
 * Whether two projected outdoor static sources carry the exact same static and dynamic visuals.
 *
 * Used by runtime re-projection to skip redundant worker geometry bakes and atlas transactions for
 * landblocks unaffected by a winter toggle.
 */
export function outdoorStaticSourcesProjectionEqual(
	a: ResolvedOutdoorStaticLayerSource,
	b: ResolvedOutdoorStaticLayerSource,
): boolean {
	if (a === b) return true;
	if (
		!authoredDynamicSourcesProjectionEqual(a.dynamicSources, b.dynamicSources)
	) {
		return false;
	}
	if (a.staticResidents.length !== b.staticResidents.length) return false;
	for (let i = 0; i < a.staticResidents.length; i += 1) {
		const ra = a.staticResidents[i];
		const rb = b.staticResidents[i];
		if (ra === undefined || rb === undefined) return false;
		if (ra === rb) continue;
		if (
			ra.setupId !== rb.setupId ||
			ra.presentation.id !== rb.presentation.id
		) {
			return false;
		}
	}
	return true;
}

function isAlphaCardSurface(material: ResolvedMaterial): boolean {
	return (material.rawSurfaceFlags & FOLIAGE_SURFACE_FLAG_MASK) !== 0;
}

function isFoliageMaterial(
	material: ResolvedMaterial,
	frostTextureIds: ReadonlySet<DatAssetId>,
): boolean {
	return (
		isAlphaCardSurface(material) &&
		material.kind === "texture" &&
		frostTextureIds.has(material.colorTextureId.toLowerCase() as DatAssetId)
	);
}

function isOpaqueRockSurface(material: ResolvedMaterial): boolean {
	return !isAlphaCardSurface(material) && material.translucency === 0;
}

/**
 * Clone one presentation in a single per-material pass so composite setups (such as boulders with
 * attached bushes, e.g. `0x0200035f`) can receive both foliage snow dusting (`BASE1_CLIP_MAP` /
 * `ALPHA` cards carrying a known foliage texture) and upward-normal surface snow caps on their
 * opaque non-foliage surfaces.
 *
 * Returns the original presentation reference if no surface changes.
 */
function winterShadedPresentationFor(
	presentation: ResolvedObjectPresentation,
	foliageStrength: number,
	foliageDesaturation: number,
	surfaceStrength: number,
	frostTextureIds: ReadonlySet<DatAssetId>,
	cache: Map<
		ResolvedObjectPresentation,
		Map<number, ResolvedObjectPresentation>
	>,
): ResolvedObjectPresentation {
	const modeMask =
		(foliageStrength > 0 ? 1 : 0) | (surfaceStrength > 0 ? 2 : 0);
	if (modeMask === 0) return presentation;

	let byMode = cache.get(presentation);
	const cached = byMode?.get(modeMask);
	if (cached !== undefined) return cached;

	const foliageSuffix = `winter-frost:${foliageStrength.toFixed(2)}:${foliageDesaturation.toFixed(2)}`;
	const surfaceSuffix = `winter-surface:${surfaceStrength.toFixed(2)}`;
	let appliedFoliage = false;
	let appliedSurface = false;

	const parts = presentation.parts.map((part) => {
		let partChanged = false;
		const materials = part.materials.map((material): ResolvedMaterial => {
			if (foliageStrength > 0 && isFoliageMaterial(material, frostTextureIds)) {
				appliedFoliage = true;
				partChanged = true;
				return {
					...material,
					id: `${material.id}|${foliageSuffix}` as ResolvedMaterialId,
					winterFrost: foliageStrength,
					winterFrostMode: "foliage",
					winterFrostDesaturation: foliageDesaturation,
				};
			}
			if (surfaceStrength > 0 && isOpaqueRockSurface(material)) {
				appliedSurface = true;
				partChanged = true;
				return {
					...material,
					id: `${material.id}|${surfaceSuffix}` as ResolvedMaterialId,
					winterFrost: surfaceStrength,
					winterFrostMode: "surface",
				};
			}
			return material;
		});
		return partChanged ? { ...part, materials } : part;
	});

	let result = presentation;
	if (appliedFoliage || appliedSurface) {
		const suffix =
			appliedFoliage && appliedSurface
				? `${foliageSuffix}|${surfaceSuffix}`
				: appliedFoliage
					? foliageSuffix
					: surfaceSuffix;
		result = {
			...presentation,
			id: `${presentation.id}|${suffix}`,
			appearanceKey: `${presentation.appearanceKey}|${suffix}`,
			parts,
		};
	}

	if (byMode === undefined) {
		byMode = new Map();
		cache.set(presentation, byMode);
	}
	byMode.set(modeMask, result);
	return result;
}
