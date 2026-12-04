import { AABB3, Mat4, Vec3 } from "../math/types";
import { landblockVec3, type LandblockVec3 } from "../../assets/ac-frame";
import {
	type StaticObjectGeometryPreparationJob,
	type StaticObjectGeometryPreparationResult,
} from "./static-object-geometry-worker";
import {
	ClosedWorkerClient,
	type ClosedWorkerPort,
} from "../workers/closed-worker";
import { LandblockLayerKind } from "../runtime/scene-interest";

/** Runtime-owned closed geometry worker used by static-layer realization. */
export class StaticObjectGeometryWorker {
	readonly #geometry: ClosedWorkerClient<
		StaticObjectGeometryPreparationJob,
		StaticObjectGeometryPreparationResult | null
	>;

	constructor(options: {
		readonly createGeometryWorker: () => ClosedWorkerPort;
	}) {
		this.#geometry = new ClosedWorkerClient(options.createGeometryWorker());
	}

	static build(): StaticObjectGeometryWorker {
		return new StaticObjectGeometryWorker({
			createGeometryWorker: () =>
				new Worker(
					new URL("./static-object-geometry-worker.entry.ts", import.meta.url),
					{
						type: "module",
					},
				) as unknown as ClosedWorkerPort,
		});
	}

	async prepare(
		job: StaticObjectGeometryPreparationJob,
	): Promise<StaticObjectGeometryPreparationResult | null> {
		// Dynamic sources and retained outdoor/EnvCell static layers remain runtime-owned.
		// Keeping Objects and Generated buffers non-transferred allows in-place seasonal
		// re-projection from retained raw sources without detaching buffers across landblocks.
		const runtimeOwnedBuffers =
			job.layer === LandblockLayerKind.EnvCells ||
			job.layer === LandblockLayerKind.Objects ||
			job.layer === LandblockLayerKind.Generated
				? geometryBuffers([
						...job.source.staticResidents,
						...job.source.dynamicSources,
					])
				: geometryBuffers(job.source.dynamicSources);
		const workerJob: StaticObjectGeometryPreparationJob = {
			...job,
			source: { ...job.source, dynamicSources: [] },
		};
		const result = await this.#geometry.dispatch(
			workerJob,
			geometryInputTransferables(workerJob, runtimeOwnedBuffers),
		);
		return result === null ? null : hydrateGeometryResult(result);
	}

	destroy(): void {
		this.#geometry.destroy();
	}
}

function geometryInputTransferables(
	job: StaticObjectGeometryPreparationJob,
	runtimeOwnedBuffers: ReadonlySet<ArrayBuffer>,
): Transferable[] {
	const buffers = geometryBuffers(job.source.staticResidents);
	return [...buffers].filter((buffer) => !runtimeOwnedBuffers.has(buffer));
}

function geometryBuffers(
	residents: ResolvedGeometryResidents,
): Set<ArrayBuffer> {
	const buffers = new Set<ArrayBuffer>();
	for (const resident of residents) {
		for (const part of resident.presentation.parts) {
			addTransferable(buffers, part.geometry.positions.buffer);
			addTransferable(buffers, part.geometry.normals.buffer);
			addTransferable(buffers, part.geometry.textureCoordinates.buffer);
			addTransferable(buffers, part.geometry.indices.buffer);
			addTransferable(buffers, part.geometry.materialSlotIndices.buffer);
			addTransferable(buffers, part.geometry.materialWrapModes.buffer);
			addTransferable(buffers, part.geometry.materialSideKinds.buffer);
			addTransferable(buffers, part.geometry.materialSideTypes.buffer);
			addTransferable(buffers, part.geometry.materialStippling.buffer);
		}
	}
	return buffers;
}

function addTransferable(
	target: Set<ArrayBuffer>,
	buffer: ArrayBufferLike,
): void {
	if (!(buffer instanceof ArrayBuffer)) {
		throw new Error(
			"Static-object worker inputs must use transferable ArrayBuffers.",
		);
	}
	target.add(buffer);
}

type ResolvedGeometryResidents =
	StaticObjectGeometryPreparationJob["source"]["staticResidents"];

function hydrateGeometryResult(
	result: StaticObjectGeometryPreparationResult,
): StaticObjectGeometryPreparationResult {
	return {
		...result,
		objects: result.objects.map((object) => ({
			bounds: new AABB3(
				new Vec3(object.bounds.min.x, object.bounds.min.y, object.bounds.min.z),
				new Vec3(object.bounds.max.x, object.bounds.max.y, object.bounds.max.z),
			),
			drawUnits: object.drawUnits.map((drawUnit) =>
				drawUnit.transparentSort === null
					? drawUnit
					: {
							...drawUnit,
							transparentSort: {
								...drawUnit.transparentSort,
								center: hydrateLandblockVec3(drawUnit.transparentSort.center),
							},
						},
			),
			frameStreamedInstances: object.frameStreamedInstances.map((template) => ({
				...template,
				instance: {
					...template.instance,
					sourceToLandblock: hydrateMat4(template.instance.sourceToLandblock),
				},
				transparentSort: {
					...template.transparentSort,
					center: hydrateLandblockVec3(template.transparentSort.center),
				},
			})),
		})),
	};
}

/** Restore a structured-cloned sort center to a real Vec3 in the frame the worker emitted it in. */
function hydrateLandblockVec3(center: LandblockVec3): LandblockVec3 {
	return landblockVec3(new Vec3(center.x, center.y, center.z));
}

function hydrateMat4(matrix: Mat4): Mat4 {
	return new Mat4(
		matrix.m11,
		matrix.m12,
		matrix.m13,
		matrix.m14,
		matrix.m21,
		matrix.m22,
		matrix.m23,
		matrix.m24,
		matrix.m31,
		matrix.m32,
		matrix.m33,
		matrix.m34,
		matrix.m41,
		matrix.m42,
		matrix.m43,
		matrix.m44,
	);
}
