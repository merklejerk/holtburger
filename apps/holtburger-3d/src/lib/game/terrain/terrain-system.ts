import type { LandblockOwnerId } from "../game-types";
import type { AABB3 } from "../math/types";
import type { Vec3 } from "../math/types";
import {
	createLandblockWorldOrigin,
	getLandblockCoordinates,
	landblockAtWorldPoint,
} from "../landblocks";
import type { SceneGraph, SceneNodeId, ScenePlacement } from "../scene";
import type { GeometryManager } from "../geometry/geometry-manager";
import {
	createTerrainGeometryKey,
	type TerrainGeometryKey,
} from "../geometry/types";
import { IntegerTexture2DFormat } from "../renderer/resource-manager";
import type { Texture2DUpload } from "../renderer/resource-manager";
import type {
	GeneratedTextureSource,
	TextureManager,
} from "../textures/texture-manager";
import {
	TERRAIN_COMPOSITION_TABLE_HEIGHT,
	type TerrainCompositionTable,
} from "./composition-table";
import type { TerrainGenerator } from "./terrain-generator";
import { sampleLandblockTerrainCode } from "../environment/winter-terrain";
import {
	sampleTerrainSurface,
	type TerrainSurfaceSample,
} from "./terrain-surface";
import {
	terrainGeneratedTextureKeys,
	terrainTextureKeysFromFacts,
	type RealizedTerrainResources,
	type TerrainDrawUnit,
	type TerrainGeneratedTextureKeys,
	type TerrainGenerationResult,
	type TerrainGenerationSource,
	type TerrainSourceInstallation,
} from "./types";

/** One resolved terrain source and every stable resource identity it owns. */
interface ResolvedTerrainSource<TOwnerId extends string> {
	/** Runtime layer owner retaining this source's geometry and textures. */
	readonly owner: TOwnerId;
	readonly input: TerrainSourceInstallation;
	readonly geometry: TerrainGeometryKey;
	readonly generatedTextures: TerrainGeneratedTextureKeys;
}

/** One installed landblock's authored terrain, paired with the block it belongs to. */
export interface InstalledTerrain {
	readonly landblockId: LandblockOwnerId;
	/** Authoritative authored terrain generation source (raw DAT samples, used by ambient audio). */
	readonly generation: TerrainGenerationSource;
	/** Visual terrain samples (projected when seasonal presentation is active; aliases `generation.terrainSamples` otherwise). */
	readonly visualTerrainSamples: Uint16Array;
}

/** Optional pure projection from authored terrain generation source to visual terrain samples. */
export type VisualTerrainSampleProjector = (
	generation: TerrainGenerationSource,
) => Uint16Array;

interface LoadingTerrainInstallation<TOwnerId extends string> {
	readonly kind: "loading";
	readonly source: ResolvedTerrainSource<TOwnerId>;
	readonly visualTerrainSamples: Uint16Array;
	readonly generationToken: number;
}

interface FailedTerrainInstallation<TOwnerId extends string> {
	readonly kind: "failed";
	readonly source: ResolvedTerrainSource<TOwnerId>;
	readonly visualTerrainSamples: Uint16Array;
	readonly generationToken: number;
}

interface RealizedTerrainInstallation<TOwnerId extends string> {
	readonly kind: "realized";
	readonly source: ResolvedTerrainSource<TOwnerId>;
	readonly visualTerrainSamples: Uint16Array;
	readonly generationToken: number;
	readonly resources: RealizedTerrainResources;
	/**
	 * The landblock's draw unit, assembled once when it realizes.
	 *
	 * Every field derives from the realized installation, so it is built here rather than rebuilt
	 * per frame, and its stable identity lets consumers cache their own derivations against it.
	 * Residency is deliberately *not* folded in: the shared region texture arrays it names can
	 * still be preparing at realization and become resident later, so whether it may be drawn
	 * stays a per-frame question.
	 */
	readonly drawUnit: TerrainDrawUnit;
}

type TerrainInstallation<TOwnerId extends string> =
	| LoadingTerrainInstallation<TOwnerId>
	| FailedTerrainInstallation<TOwnerId>
	| RealizedTerrainInstallation<TOwnerId>;

/** Complete source and spatial publication for one interested terrain layer. */
export interface TerrainSystemArtifact {
	readonly placement: ScenePlacement;
	/** Landblock-local bounds paired with terrain's identity root transform. */
	readonly localBounds: AABB3;
	readonly source: TerrainSourceInstallation;
}

/** Owns terrain generation state, generated geometry, and per-landblock draw-unit selection. */
export class TerrainSystem<
	TManagerOwnerId extends string = string,
	TOwnerId extends TManagerOwnerId = TManagerOwnerId,
> {
	readonly #generator: TerrainGenerator;
	readonly #geometry: GeometryManager<TManagerOwnerId>;
	readonly #textures: TextureManager<TManagerOwnerId>;
	/** Creates a private geometry/texture lease owner for each installed source. */
	readonly #ownerForLandblock: (landblockId: LandblockOwnerId) => TOwnerId;
	readonly #scene: SceneGraph;
	readonly #nodes = new Map<TOwnerId, SceneNodeId>();
	readonly #nodeLandblocks = new Map<SceneNodeId, LandblockOwnerId>();
	readonly #installations = new Map<
		LandblockOwnerId,
		TerrainInstallation<TOwnerId>
	>();
	/**
	 * Landblocks whose draw-unit resources have all been observed resident.
	 *
	 * Residency only ever goes from pending to satisfied within one installation, so this latches
	 * the check rather than repeating six resource lookups for every visible landblock every frame.
	 */
	readonly #residentDrawUnits = new Set<LandblockOwnerId>();
	/**
	 * Bumped whenever the installed set or visual terrain projection changes, so consumers that
	 * derive from resident terrain can tell their derivation is stale without diffing every frame.
	 */
	#installationRevision = 0;
	#visualTerrainProjector: VisualTerrainSampleProjector | null = null;
	#nextGenerationToken = 0;
	#destroyed = false;

	constructor(
		scene: SceneGraph,
		generator: TerrainGenerator,
		geometry: GeometryManager<TManagerOwnerId>,
		textures: TextureManager<TManagerOwnerId>,
		ownerForLandblock: (landblockId: LandblockOwnerId) => TOwnerId,
	) {
		this.#scene = scene;
		this.#generator = generator;
		this.#geometry = geometry;
		this.#textures = textures;
		this.#ownerForLandblock = ownerForLandblock;
	}

	/** Install one terrain source and its stable scene attachment. */
	install(ownerId: TOwnerId, artifact: TerrainSystemArtifact): SceneNodeId {
		const existing = this.#nodes.get(ownerId);
		if (existing) return existing;
		this.removeOwner(ownerId);
		this.#installSource(artifact.source);
		const nodeId = this.#scene.createNode({
			...artifact.placement,
			cullingGroup: "terrain",
			localBounds: artifact.localBounds,
			parentId: null,
		});
		this.#nodes.set(ownerId, nodeId);
		this.#nodeLandblocks.set(nodeId, artifact.source.landblockId);
		this.#syncSceneBoundsForLandblock(artifact.source.landblockId);
		return nodeId;
	}

	/** Drop one installation, including its owned node and retained source resources. */
	removeOwner(ownerId: TOwnerId): void {
		const nodeId = this.#nodes.get(ownerId);
		if (!nodeId) return;
		const landblockId = this.#nodeLandblocks.get(nodeId);
		if (!landblockId)
			throw new Error(`Terrain node ${nodeId} has no landblock.`);
		this.#scene.destroyNode(nodeId);
		this.#nodes.delete(ownerId);
		this.#nodeLandblocks.delete(nodeId);
		this.#removeSource(landblockId);
	}

	/** Reserve a newly interested source's resources and start one generation operation. */
	#installSource(input: TerrainSourceInstallation): void {
		if (this.#destroyed) {
			throw new Error(
				"Cannot install terrain after TerrainSystem is destroyed.",
			);
		}
		if (this.#installations.has(input.landblockId)) return;

		const source = this.#resolveSource(input);
		this.#reserveSourceResources(source);
		try {
			this.#publishComposition(source);
		} catch (error) {
			this.#releaseSourceResources(source);
			throw error;
		}
		const visualTerrainSamples = this.#projectVisualSamples(input.generation);
		const generationToken = ++this.#nextGenerationToken;
		const installation: LoadingTerrainInstallation<TOwnerId> = {
			kind: "loading",
			source,
			visualTerrainSamples,
			generationToken,
		};
		this.#installations.set(input.landblockId, installation);
		this.#installationRevision += 1;
		void this.#generateAndRealize(
			input.landblockId,
			source,
			visualTerrainSamples,
			generationToken,
		);
	}

	/**
	 * Update the optional visual terrain sample projector and re-generate affected landblocks in-place.
	 *
	 * Preserves authoritative `generation.terrainSamples` untouched (so ambient audio never shifts),
	 * skips landblocks whose projected samples are byte-identical, and keeps previously realized draw
	 * units visible while worker generation runs so sliders and toggles never flicker empty ground.
	 */
	setVisualTerrainProjector(
		projector: VisualTerrainSampleProjector | null,
	): void {
		if (this.#destroyed) return;
		this.#visualTerrainProjector = projector;
		let anyChanged = false;
		for (const [landblockId, installation] of this.#installations) {
			if (installation.kind === "failed") continue;
			const nextSamples = this.#projectVisualSamples(
				installation.source.input.generation,
			);
			if (uint16ArraysEqual(nextSamples, installation.visualTerrainSamples)) {
				continue;
			}
			anyChanged = true;
			const generationToken = ++this.#nextGenerationToken;
			this.#installations.set(landblockId, {
				...installation,
				visualTerrainSamples: nextSamples,
				generationToken,
			});
			void this.#generateAndRealize(
				landblockId,
				installation.source,
				nextSamples,
				generationToken,
			);
		}
		if (anyChanged) {
			this.#installationRevision += 1;
		}
	}

	/** Drop one terrain source and release resources retained by its layer owner. */
	#removeSource(landblockId: LandblockOwnerId): void {
		const installation = this.#installations.get(landblockId);
		if (!installation) return;
		this.#installations.delete(landblockId);
		this.#residentDrawUnits.delete(landblockId);
		this.#installationRevision += 1;
		this.#releaseSourceResources(installation.source);
	}

	/** Select one already-realized terrain draw unit for a visible landblock. */
	getDrawUnit(nodeId: SceneNodeId): TerrainDrawUnit | null {
		const landblockId = this.#nodeLandblocks.get(nodeId);
		if (!landblockId) return null;
		const installation = this.#installations.get(landblockId);
		if (!installation || installation.kind !== "realized") return null;
		// Residency is rechecked per frame because the shared region arrays this draw unit names
		// can finish preparing after the landblock realizes.
		return this.hasResidentDrawUnit(landblockId) ? installation.drawUnit : null;
	}

	/** Whether one landblock owns a complete GPU-backed terrain draw unit. */
	hasResidentDrawUnit(landblockId: LandblockOwnerId): boolean {
		if (this.#residentDrawUnits.has(landblockId)) return true;
		const installation = this.#installations.get(landblockId);
		if (installation?.kind !== "realized") return false;
		if (!this.#hasDrawUnit(installation.drawUnit)) return false;
		this.#residentDrawUnits.add(landblockId);
		return true;
	}

	/** Whether one landblock owns installed terrain source and spatial-placement authority. */
	hasInstalledSource(landblockId: LandblockOwnerId): boolean {
		return this.#installations.has(landblockId);
	}

	/** Assemble one realized landblock's draw unit from facts that cannot change afterwards. */
	#buildDrawUnit(
		landblockId: LandblockOwnerId,
		source: ResolvedTerrainSource<TOwnerId>,
	): TerrainDrawUnit {
		return {
			kind: "landblock",
			composition: source.generatedTextures.composition,
			coordinates: getLandblockCoordinates(landblockId),
			geometry: source.geometry,
			landblockId,
			surfaceField: source.generatedTextures.surfaceField,
			textures: terrainTextureKeysFromFacts(source.input.presentation.textures),
		};
	}

	/** Sample source-proven terrain height without waiting for generated GPU resources. */
	/**
	 * Authored terrain for every installed landblock, for consumers that classify the ground itself.
	 *
	 * Deliberately narrow and read-only: the ambient scan needs the packed terrain word and the
	 * geometry to measure distance to it, and nothing else this system holds.
	 */
	/** Changes whenever a landblock's terrain is installed or removed. */
	get installationRevision(): number {
		return this.#installationRevision;
	}

	*listInstalledTerrain(): Generator<InstalledTerrain> {
		for (const [landblockId, installation] of this.#installations) {
			yield {
				generation: installation.source.input.generation,
				visualTerrainSamples: installation.visualTerrainSamples,
				landblockId,
			};
		}
	}

	/**
	 * The active region's mean colour per terrain code, or null before it publishes.
	 *
	 * Every installed landblock in a region names the same terrain-colour array, so the first
	 * installation answers for all of them. Null is an ordinary early state, not a failure: colours
	 * publish asynchronously and a consumer that cannot yet colour terrain should wait rather than
	 * invent a palette.
	 */
	terrainColorPalette(): Float32Array | null {
		for (const installation of this.#installations.values()) {
			const key = installation.source.input.presentation.textures.colors.key;
			if (!this.#textures.hasTexture(key)) return null;
			return this.#textures.getTerrainColorTextureArrayBinding(key).palette
				.colors;
		}
		return null;
	}

	querySurfaceAtWorldPoint(point: Vec3): TerrainSurfaceSample | null {
		const landblockId = landblockAtWorldPoint(point);
		if (!landblockId) return null;
		const installation = this.#installations.get(landblockId);
		if (!installation) return null;
		const origin = createLandblockWorldOrigin(landblockId);
		return sampleTerrainSurface(
			installation.source.input.generation,
			point.x - origin.x,
			point.z - origin.z,
		);
	}

	/** Read the unmodified raw DAT terrain source for one installed landblock, or null if absent. */
	getRawTerrainSource(
		landblockId: LandblockOwnerId,
	): TerrainGenerationSource | null {
		return (
			this.#installations.get(landblockId)?.source.input.generation ?? null
		);
	}

	/** Sample the raw authored DAT terrain code (0..31) nearest one world point, or null if absent. */
	queryTerrainCodeAtWorldPoint(point: Pick<Vec3, "x" | "z">): number | null {
		const landblockId = landblockAtWorldPoint(point);
		if (!landblockId) return null;
		const installation = this.#installations.get(landblockId);
		if (!installation) return null;
		const generation = installation.source.input.generation;
		const origin = createLandblockWorldOrigin(landblockId);
		return sampleLandblockTerrainCode(
			generation.terrainSamples,
			point.x - origin.x,
			point.z - origin.z,
			generation.gridSize,
			generation.tileSize,
		);
	}

	/** Reject all later worker completions and clear terrain source state. */
	async destroy(): Promise<void> {
		if (this.#destroyed) return;
		this.#destroyed = true;
		for (const ownerId of [...this.#nodes.keys()]) this.removeOwner(ownerId);
		for (const installation of this.#installations.values())
			this.#releaseSourceResources(installation.source);
		this.#installations.clear();
		this.#residentDrawUnits.clear();
		this.#nodes.clear();
		this.#nodeLandblocks.clear();
	}

	#projectVisualSamples(generation: TerrainGenerationSource): Uint16Array {
		return this.#visualTerrainProjector === null
			? generation.terrainSamples
			: this.#visualTerrainProjector(generation);
	}

	async #generateAndRealize(
		landblockId: LandblockOwnerId,
		source: ResolvedTerrainSource<TOwnerId>,
		visualTerrainSamples: Uint16Array,
		generationToken: number,
	): Promise<void> {
		try {
			const generation =
				visualTerrainSamples === source.input.generation.terrainSamples
					? source.input.generation
					: {
							...source.input.generation,
							terrainSamples: visualTerrainSamples,
						};
			const result = await this.#generator.generate(generation);
			const current = this.#installations.get(landblockId);
			if (
				current === undefined ||
				current.source !== source ||
				current.generationToken !== generationToken
			) {
				return;
			}
			const resources = this.#realizeResult(source, result);
			const afterRealize = this.#installations.get(landblockId);
			if (
				afterRealize === undefined ||
				afterRealize.source !== source ||
				afterRealize.generationToken !== generationToken
			) {
				return;
			}
			this.#installations.set(landblockId, {
				kind: "realized",
				source,
				visualTerrainSamples,
				generationToken,
				resources,
				drawUnit: this.#buildDrawUnit(landblockId, source),
			});
			this.#syncSceneBoundsForLandblock(landblockId);
		} catch (error) {
			const current = this.#installations.get(landblockId);
			if (
				current === undefined ||
				current.source !== source ||
				current.generationToken !== generationToken
			) {
				return;
			}
			// Geometry publication precedes the generated surface fields. Release the whole source owner
			// on any failure so a failed installation cannot retain a partial device realization.
			this.#releaseSourceResources(source);
			this.#residentDrawUnits.delete(landblockId);
			this.#installations.set(landblockId, {
				kind: "failed",
				source,
				visualTerrainSamples,
				generationToken,
			});
			console.error(error);
		}
	}

	#realizeResult(
		source: ResolvedTerrainSource<TOwnerId>,
		result: TerrainGenerationResult,
	): RealizedTerrainResources {
		this.#geometry.replaceGeometry({
			geometry: result.geometry,
			key: source.geometry,
		});
		this.#textures.replaceGeneratedTexture({
			key: source.generatedTextures.surfaceField,
			upload: createTerrainSurfaceUpload(result.surfaceField),
		});
		return {
			bounds: result.bounds,
		};
	}

	#publishComposition(source: ResolvedTerrainSource<TOwnerId>): void {
		const composition: GeneratedTextureSource = {
			key: source.generatedTextures.composition,
			upload: createTerrainCompositionUpload(
				source.input.presentation.compositionTable,
			),
		};
		this.#textures.upsertGeneratedTextures([composition]);
	}

	#resolveSource(
		input: TerrainSourceInstallation,
	): ResolvedTerrainSource<TOwnerId> {
		return {
			generatedTextures: terrainGeneratedTextureKeys(
				input.landblockId,
				input.presentation,
			),
			geometry: createTerrainGeometryKey(input.landblockId),
			input,
			owner: this.#ownerForLandblock(input.landblockId),
		};
	}

	#reserveSourceResources(source: ResolvedTerrainSource<TOwnerId>): void {
		this.#geometry.reserveKeys(source.owner, [source.geometry]);
		this.#textures.reserveKeys(source.owner, [
			source.generatedTextures.composition,
			source.generatedTextures.surfaceField,
		]);
		void this.#textures.retain(
			source.owner,
			Object.values(source.input.presentation.textures),
		);
	}

	#releaseSourceResources(source: ResolvedTerrainSource<TOwnerId>): void {
		this.#textures.dropOwner(source.owner);
		this.#geometry.dropOwner(source.owner);
	}

	#hasDrawUnit(drawUnit: TerrainDrawUnit): boolean {
		return (
			this.#geometry.hasGeometry(drawUnit.geometry) &&
			this.#textures.hasTexture(drawUnit.surfaceField) &&
			this.#textures.hasTexture(drawUnit.composition) &&
			Object.values(drawUnit.textures).every((key) =>
				this.#textures.hasTexture(key),
			)
		);
	}

	/**
	 * Publish generated bounds once a landblock realizes.
	 *
	 * Install-time bounds come from the artifact, which predates generation. The generated mesh
	 * knows its own extent exactly, so replacing them tightens culling. Bounds no longer depend on
	 * the render anchor, because every landblock has exactly one mesh.
	 */
	#syncSceneBoundsForLandblock(landblockId: LandblockOwnerId): void {
		const installation = this.#installations.get(landblockId);
		if (installation?.kind !== "realized") return;
		for (const [nodeId, nodeLandblockId] of this.#nodeLandblocks) {
			if (nodeLandblockId === landblockId) {
				this.#scene.updateBounds(nodeId, installation.resources.bounds);
			}
		}
	}
}

/** Device upload shared by authored terrain and the ocean backdrop. */
export function createTerrainSurfaceUpload(
	field: TerrainGenerationResult["surfaceField"],
): Texture2DUpload {
	return {
		data: field.cellPcodes,
		format: IntegerTexture2DFormat.R32UI,
		height: field.height,
		mipLevels: 1,
		width: field.width,
	};
}

/** Regional composition upload shared by every terrain shader source. */
export function createTerrainCompositionUpload(
	table: TerrainCompositionTable,
): Texture2DUpload {
	if (!Number.isInteger(table.width) || table.width <= 0) {
		throw new Error(
			"Terrain composition table width must be a positive integer.",
		);
	}
	const expectedTexels = table.width * TERRAIN_COMPOSITION_TABLE_HEIGHT * 4;
	if (table.texels.length !== expectedTexels) {
		throw new Error(
			`Terrain composition table contains ${table.texels.length} values; expected ${expectedTexels}.`,
		);
	}
	return {
		data: table.texels,
		format: IntegerTexture2DFormat.RGBA32UI,
		height: TERRAIN_COMPOSITION_TABLE_HEIGHT,
		mipLevels: 1,
		width: table.width,
	};
}

function uint16ArraysEqual(a: Uint16Array, b: Uint16Array): boolean {
	if (a === b) return true;
	if (a.length !== b.length) return false;
	for (let i = 0; i < a.length; i += 1) {
		if (a[i] !== b[i]) return false;
	}
	return true;
}
