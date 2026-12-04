import type { WebGL2FailureReport } from "../renderer/webgl2/webgl2-failure-diagnostics";
import type { HostPresentationResources } from "./host-presentation-assets";
import { optionalPresentationContent } from "../../assets/optional-presentation-content";
import { PresentationTeardownStack } from "./presentation-teardown";
import { ActiveRegionHostSource } from "../../assets/active-region-host-source";
import { AudioHostSource } from "../../assets/audio-host-source";
import { LandblockProfileHostSource } from "../../assets/landblock-profile-host-source";
import { CachedLandblockProfileSource } from "../../assets/landblock-profile-source";
import { LandblockSourceHostBatch } from "../../assets/landblock-source-host-batch";
import { PhysicsScriptTableHostSource } from "../../assets/physics-script-table-host-source";
import { SkyHostSource } from "../../assets/sky-host-source";
import { WinterPresentationHostSource } from "../../assets/winter-presentation-host-source";
import { SoundTableHostSource } from "../../assets/sound-table-host-source";
import { WebAudioDevice } from "../../assets/web-audio-device";
import type { ActiveRegionSource } from "../../assets/active-region-source";
import type { HostTransport } from "../../host/host-transport";
import { StandardCommitPipeline } from "../commit/pipeline";
import { WebGL2Device } from "../renderer/webgl2/webgl2-device";
import type { FrameSettings } from "../renderer/renderer";
import { ActiveRegionStaticDetailOwner } from "../resolution/active-region-static-detail";
import { GamePresentationRuntime } from "./game-presentation-runtime";
import type { TextureFilteringCapabilities } from "../renderer/webgl2/texture-filtering-policy";
import type { PortalWarpDriveTuning } from "../renderer/portal/portal-warp-drive-tuning";
import type { LandblockSourceBatchSource } from "../../assets/landblock-source-batch";
import type { AmbientRegionFacts } from "../systems/ambient-region";
import {
	loadPortalTransitionAssets,
	preparePortalTransitionAudio,
} from "../../client/portal-transition-assets";

/** Explicit browser dependencies for one imperative presentation composition. */
export interface GamePresentationOwnerDependencies {
	readonly canvas: HTMLCanvasElement;
	/** App-owned persistence receives first-failure evidence before runtime teardown. */
	readonly onRendererFailure?: (report: WebGL2FailureReport) => void;
	/** Explicit opt-in for synchronous per-upload `gl.getError()` checks (`--gl-error-checks`). */
	readonly checkWebGLUploadErrors: boolean;
	readonly hostTransport: HostTransport;
	/** Borrowed app-owned content assets; world construction and rollback never destroy them. */
	readonly presentationResources: HostPresentationResources;
	readonly audioTuning: GamePresentationAudioTuning;
	/** Mode-owned initial display policy forwarded to the shared runtime. */
	readonly frameSettings: FrameSettings;
	/** Mode-owned portal transition look forwarded unchanged into the renderer device. */
	readonly portalWarpDriveTuning: PortalWarpDriveTuning;
	/** Optional lifecycle signal; construction stops between expensive host/GPU steps when aborted. */
	readonly signal?: AbortSignal;
	/** Injectable for focused browser tests without changing the runtime's audio policy. */
	readonly audioContextFactory?: () => AudioContext;
}

/** Audio adapter tuning supplied by the composing frontend rather than chosen by this owner. */
interface GamePresentationAudioTuning {
	readonly placementSmoothingSeconds: number;
	readonly loudnessCurveExponent: number;
}

/**
 * Owns world-scene and renderer lifetime while borrowing app-owned content assets.
 *
 * This owner has no Svelte state and makes no camera, scene-interest, or presentation-policy
 * decisions. Its public values are immutable composition results; the runtime remains imperative
 * and frame-hot facts stay with the frontend that drives it.
 */
export class GamePresentationOwner {
	readonly activeRegion: ActiveRegionSource;
	readonly profileSource: CachedLandblockProfileSource;
	readonly device: WebGL2Device;
	readonly runtime: GamePresentationRuntime;
	readonly textureFilteringCapabilities: TextureFilteringCapabilities;
	readonly #teardown: PresentationTeardownStack;
	/** Browser output control retained alongside the teardown-owned audio device. */
	readonly #audioDevice: WebAudioDevice;
	/** Refresh only failed optional content while the frontend has retired its borrower. */
	readonly #retryOptionalContent: () => Promise<void>;
	#retrying: Promise<void> | null = null;
	#retirement: Promise<void> | null = null;

	private constructor(resources: {
		readonly activeRegion: ActiveRegionSource;
		readonly activeRegionSource: ActiveRegionHostSource;
		readonly commitPipeline: StandardCommitPipeline;
		readonly device: WebGL2Device;
		readonly soundTableSource: SoundTableHostSource;
		readonly audioDevice: WebAudioDevice;
		readonly audioContext: AudioContext;
		readonly profileHostSource: LandblockProfileHostSource;
		readonly profileSource: CachedLandblockProfileSource;
		readonly runtime: GamePresentationRuntime;
		readonly skySource: SkyHostSource;
		readonly winterPresentationSource: WinterPresentationHostSource;
		readonly staticDetailOwner: ActiveRegionStaticDetailOwner;
		readonly textureFilteringCapabilities: TextureFilteringCapabilities;
		readonly retryOptionalContent: () => Promise<void>;
	}) {
		this.#audioDevice = resources.audioDevice;
		this.#retryOptionalContent = resources.retryOptionalContent;
		this.activeRegion = resources.activeRegion;
		this.device = resources.device;
		this.profileSource = resources.profileSource;
		this.runtime = resources.runtime;
		this.textureFilteringCapabilities = resources.textureFilteringCapabilities;
		this.#teardown = createPresentationTeardown(resources);
	}

	/** Set browser output loudness independently of runtime sound placement. */
	setOutputVolume(volume: number): void {
		this.#audioDevice.setOutputVolume(volume);
	}

	/** Build and install one complete active-region presentation composition. */
	static async build(
		dependencies: GamePresentationOwnerDependencies,
	): Promise<GamePresentationOwner> {
		const {
			canvas,
			hostTransport,
			presentationResources,
			audioTuning,
			frameSettings,
			portalWarpDriveTuning,
			signal,
			audioContextFactory = () => new AudioContext(),
		} = dependencies;
		let activeRegionSource: ActiveRegionHostSource | undefined;
		let profileHostSource: LandblockProfileHostSource | undefined;
		let profileSource: CachedLandblockProfileSource | undefined;
		let staticDetailOwner: ActiveRegionStaticDetailOwner | undefined;
		let skySource: SkyHostSource | undefined;
		let winterPresentationSource: WinterPresentationHostSource | undefined;
		let device: WebGL2Device | undefined;
		let commitPipeline: StandardCommitPipeline | undefined;
		let runtime: GamePresentationRuntime | undefined;
		let soundTableSource: SoundTableHostSource | undefined;
		let audioDevice: WebAudioDevice | undefined;
		let audioContext: AudioContext | undefined;
		try {
			signal?.throwIfAborted();
			activeRegionSource = ActiveRegionHostSource.build(hostTransport);
			const activeRegion = await activeRegionSource.load();
			signal?.throwIfAborted();
			const sourceBatch: LandblockSourceBatchSource =
				LandblockSourceHostBatch.build(activeRegion, hostTransport);
			profileHostSource = LandblockProfileHostSource.build(hostTransport);
			profileSource = new CachedLandblockProfileSource(profileHostSource);
			const texturePixelSource = presentationResources.texturePixelSource;
			staticDetailOwner = new ActiveRegionStaticDetailOwner(texturePixelSource);
			const staticDetailBinding = await staticDetailOwner.install(activeRegion);
			signal?.throwIfAborted();
			device = await WebGL2Device.build(canvas, portalWarpDriveTuning, {
				checkUploadErrors: dependencies.checkWebGLUploadErrors,
				onFailure: dependencies.onRendererFailure,
			});
			signal?.throwIfAborted();
			const textureFilteringCapabilities =
				device.getTextureFilteringCapabilities();
			commitPipeline = await StandardCommitPipeline.build({ sourceBatch });
			signal?.throwIfAborted();
			soundTableSource = SoundTableHostSource.build(hostTransport);
			audioContext = audioContextFactory();
			audioDevice = new WebAudioDevice(
				audioContext,
				AudioHostSource.build(hostTransport),
				audioTuning.placementSmoothingSeconds,
				audioTuning.loudnessCurveExponent,
			);
			winterPresentationSource = new WinterPresentationHostSource(
				hostTransport,
			);
			runtime = await GamePresentationRuntime.build(
				device,
				commitPipeline,
				presentationResources.assets,
				PhysicsScriptTableHostSource.build(hostTransport),
				audioDevice,
				soundTableSource,
				presentationResources.particleMeshSource(),
				frameSettings,
				undefined,
				undefined,
				winterPresentationSource,
			);
			signal?.throwIfAborted();
			const liveRuntime = runtime;
			const liveAudio = audioDevice;
			const liveSoundTables = soundTableSource;
			const report = (error: Error) => liveRuntime.reportContentFailure(error);
			const preparePortal = async () => {
				const assets = await loadPortalTransitionAssets({
					audio: liveAudio,
					animation: presentationResources.animationSource,
					setupVisual: presentationResources.setupVisualSource,
					soundTable: liveSoundTables,
					reportContentFailure: report,
				});
				const installed = await optionalPresentationContent(
					liveRuntime.installPortalTransitionAssets(assets).then(() => true),
					"Portal renderer assets",
					report,
				);
				if (installed === null)
					await liveRuntime.installPortalTransitionAssets(null);
			};
			await preparePortal();
			signal?.throwIfAborted();
			runtime.installActiveRegionStaticDetails(staticDetailBinding);
			const ambient = ambientRegionFacts(activeRegion);
			if (ambient !== null) {
				signal?.throwIfAborted();
				await runtime.installAmbientRegion(ambient);
			}
			skySource = new SkyHostSource(hostTransport);
			signal?.throwIfAborted();
			const liveSkySource = skySource;
			const prepareSky = async () => {
				const sky = await optionalPresentationContent(
					liveSkySource.loadSkySource(),
					"Sky source",
					report,
				);
				if (sky === null) return false;
				return (
					(await optionalPresentationContent(
						liveRuntime.installSky(sky).then(() => true),
						"Sky renderer assets",
						report,
					)) !== null
				);
			};
			let skyReady = await prepareSky();
			signal?.throwIfAborted();
			return new GamePresentationOwner({
				activeRegion,
				activeRegionSource,
				commitPipeline,
				device,
				profileHostSource,
				profileSource,
				soundTableSource,
				audioDevice,
				audioContext,
				runtime,
				skySource,
				winterPresentationSource,
				staticDetailOwner,
				textureFilteringCapabilities,
				retryOptionalContent: async () => {
					liveRuntime.retryContentFailures();
					liveAudio.retryFailed();
					if (!liveRuntime.getPortalTransitionDiagnostics().installed)
						await preparePortal();
					else
						liveRuntime.updatePortalTransitionAudio(
							await preparePortalTransitionAudio(
								liveAudio,
								liveSoundTables,
								report,
							),
						);
					if (!skyReady) skyReady = await prepareSky();
					if (ambient !== null) await liveRuntime.installAmbientRegion(ambient);
				},
			});
		} catch (error) {
			try {
				await destroyPresentationParts({
					activeRegionSource,
					commitPipeline,
					device,
					soundTableSource,
					audioDevice,
					audioContext,
					profileHostSource,
					profileSource,
					runtime,
					skySource,
					winterPresentationSource,
					staticDetailOwner,
				});
			} catch (cleanupError) {
				throw new AggregateError(
					[error, cleanupError],
					"Presentation startup and cleanup both failed.",
					{ cause: cleanupError },
				);
			}
			throw error;
		}
	}

	/** Tear down in dependency order; repeated calls are harmless for unmount/error races. */
	destroy(): Promise<void> {
		return (this.#retirement ??= this.#close());
	}

	/** Source caches are cleared only on an explicit request, after the scene borrower retires. */
	retryPresentationContent(): Promise<void> {
		if (this.#retirement !== null)
			return Promise.reject(
				new Error("Cannot retry content after presentation retirement."),
			);
		this.#retrying ??= this.#retryOptionalContent().finally(() => {
			this.#retrying = null;
		});
		return this.#retrying;
	}

	async #close(): Promise<void> {
		// A retiring root joins its retry lane before releasing the sources and device it uses.
		if (this.#retrying !== null) await Promise.allSettled([this.#retrying]);
		await this.#teardown.close();
	}
}

interface PresentationParts {
	readonly activeRegionSource?: ActiveRegionHostSource;
	readonly commitPipeline?: StandardCommitPipeline;
	readonly device?: WebGL2Device;
	readonly soundTableSource?: SoundTableHostSource;
	readonly audioDevice?: WebAudioDevice;
	/** The world composition creates this context; the audio device only borrows it. */
	readonly audioContext?: AudioContext;
	readonly profileHostSource?: LandblockProfileHostSource;
	readonly profileSource?: CachedLandblockProfileSource;
	readonly runtime?: GamePresentationRuntime;
	readonly skySource?: SkyHostSource;
	readonly winterPresentationSource?: WinterPresentationHostSource;
	readonly staticDetailOwner?: ActiveRegionStaticDetailOwner;
}

/** Preserve the existing runtime's ordered teardown even when startup fails halfway through. */
async function destroyPresentationParts(
	parts: PresentationParts,
): Promise<void> {
	await createPresentationTeardown(parts).close();
}

function createPresentationTeardown(
	parts: PresentationParts,
): PresentationTeardownStack {
	const stack = new PresentationTeardownStack();
	// Register in acquisition order; close() releases in dependency-safe reverse order.
	stack.add(
		"active-region-source",
		parts.activeRegionSource?.destroy.bind(parts.activeRegionSource),
	);
	stack.add(
		"profile-host-source",
		parts.profileHostSource?.destroy.bind(parts.profileHostSource),
	);
	stack.add(
		"profile-source",
		parts.profileSource?.destroy.bind(parts.profileSource),
	);
	stack.add(
		"static-detail-owner",
		parts.staticDetailOwner?.teardown.bind(parts.staticDetailOwner),
	);
	stack.add("webgl-device", parts.device?.destroy.bind(parts.device));
	stack.add(
		"sound-table-source",
		parts.soundTableSource?.destroy.bind(parts.soundTableSource),
	);
	// Retire voices/device sources before closing their world-owned browser context.
	stack.add(
		"audio-context",
		parts.audioContext?.close.bind(parts.audioContext),
	);
	stack.add("audio-device", parts.audioDevice?.destroy.bind(parts.audioDevice));
	stack.add(
		"commit-pipeline",
		parts.commitPipeline?.destroy.bind(parts.commitPipeline),
	);
	stack.add("presentation-runtime", parts.runtime?.destroy.bind(parts.runtime));
	stack.add("sky-source", parts.skySource?.destroy.bind(parts.skySource));
	stack.add(
		"winter-presentation-source",
		parts.winterPresentationSource?.destroy.bind(
			parts.winterPresentationSource,
		),
	);
	return stack;
}

/** Project immutable regional ambience facts once, before the runtime begins ticking. */
function ambientRegionFacts(
	activeRegion: ActiveRegionSource,
): AmbientRegionFacts | null {
	if (!activeRegion.data.sound || !activeRegion.data.scenes) return null;
	return {
		sceneTypes: activeRegion.data.scenes.types.map((type) => ({
			soundTableIndex: type.soundTableIndex,
		})),
		tables: activeRegion.data.sound.tables.map((table) => ({
			soundTableId: table.soundTableId,
			sounds: table.sounds,
		})),
		terrainTypes:
			activeRegion.data.terrain?.types.map((type) => ({
				sceneTypes: type.sceneTypes,
			})) ?? [],
	};
}
