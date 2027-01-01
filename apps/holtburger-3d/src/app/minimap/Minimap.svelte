<script lang="ts" module>
	/**
	 * Bezel thickness as a fraction of the widget's diameter.
	 *
	 * Proportional rather than a fixed pixel width so the frame, its cardinal letters, and the map
	 * disc scale together when the widget is resized, the way one piece of compass art would.
	 */
	const RIM_FRACTION = 0.055;
	/** Multiplicative step shared by wheel and button zoom. */
	const ZOOM_FACTOR = 1.2;
	/** Map disc radius in the compass viewBox's units, where the frame's outer edge is 100. */
	const DISC_RADIUS = 100 - RIM_FRACTION * 200;
	/**
	 * Cardinal letters are centred on the frame's outer edge, so they spill past it.
	 *
	 * The bezel is too narrow to hold a letter worth reading, and letters that overhang the rim stay
	 * legible without widening the frame to accommodate them. The compass SVG therefore draws
	 * outside its own viewBox, which is why it is the one element allowed to overflow.
	 */
	const CARDINAL_RADIUS = 100;
	/** Translucent camera field of view, painted above map markers. */
	const CAMERA_CONE_FILL = "rgba(230, 230, 245, 0.12)";

	/** Reapplying identical SVG/ARIA attributes still schedules browser mutation work. */
	function setAttributeIfChanged(
		element: Element,
		name: string,
		value: string,
	): void {
		if (element.getAttribute(name) !== value) element.setAttribute(name, value);
	}

	/** Controlled-character arrow dimensions in canvas pixels. */
	const CONTROLLED_ARROW_LENGTH = 11;
	const CONTROLLED_ARROW_HALF_WIDTH = 5;
	/** Generous pointer target around deliberately small map markers. */
	const BLIP_HIT_RADIUS = 8;
	const EMPTY_ALERT_GUIDS: ReadonlySet<number> = new Set();
	/** Ignore click-scale pointer jitter before detaching the viewed centre. */
	const MINIMAP_PAN_DRAG_THRESHOLD_PIXELS = 3;
</script>

<script lang="ts">
	import { observeUiTheme } from "../theme/ui-theme";
	import {
		readMinimapMarkers,
		drawMinimapMarker,
		type MinimapMarker,
		type MinimapIconCategory,
	} from "./marker";
	import ZoomInIcon from "../../assets/icons/hud-add.svg?component";
	import ZoomOutIcon from "../../assets/icons/minimap-zoom-out.svg?component";
	import MinimapResetIcon from "../../assets/icons/minimap-reset.svg?component";
	import MinimapSelectionReticleIcon from "../../assets/icons/minimap-selection-reticle.svg?component";
	import MapWaypointDirectionIcon from "../../assets/icons/map-waypoint-direction.svg?component";
	import MapWaypointPinIcon from "../../assets/icons/map-waypoint-pin.svg?component";
	import { formatWaypointDistance } from "../../lib/game/map/map-waypoint";
	import { onDestroy, onMount, type Snippet } from "svelte";
	import { UI_LAYERS } from "../hud/hud-layers";
	import { useHudPanelStack } from "../hud/hud-panel-stack.svelte";
	import type { ResizeEdges } from "../ui/resize-edges";
	import LayoutControls from "../ui/LayoutControls.svelte";

	import {
		trackUiPointerGesture,
		pointerUiScale,
		uiScale,
		uiLocalSize,
		UI_SCALE_CHANGE_EVENT,
	} from "../theme/ui-scale";
	import { MapRenderer } from "../../lib/game/map/map-renderer";
	import { selectMapBlips } from "../../lib/game/map/map-blips";
	import {
		MAP_BLIP_FILL_COLORS,
		MAP_BLIP_RADIUS_PIXELS,
		MAP_DOOR_THICKNESS_PIXELS,
		mapBlipFillStyle,
	} from "../../lib/game/map/map-appearance";
	import {
		type MapViewParameters,
		clampMapViewDiameter,
		mapCenterAfterCanvasDrag,
		mapEnvironment,
		mapUpHeadingRadians,
		projectMapView,
		projectMapWorldPoint,
		type ProjectedMapView,
	} from "../../lib/game/map/map-view";
	import { formatWorldMapCoordinates } from "../../lib/game/map/map-coordinates";
	import {
		captureMinimapGpuDrawState,
		closestMinimapSelectionGuid,
		isMinimapIconAppearance,
		minimapSelectionReticle,
		minimapTargetDistance,
		resizeMinimapBounds,
		minimapViewDiameter,
		sameMinimapGpuDrawState,
		type MinimapFrame,
		type MinimapResizeBounds,
		type MinimapFooterExtent,
		type MinimapGpuDrawState,
		type MinimapSelectionHitTarget,
		type MinimapSelectionReticle,
		type MinimapState,
		type MinimapGeometry,
		type MinimapSubject,
	} from "./frame";
	import {
		ANCHORED_MINIMAP_PAN_STATE,
		detachMinimapPan,
		minimapPanCenter,
		reanchorMinimapPanAfterSubjectTravel,
		type MinimapPanState,
	} from "./pan-policy";
	import {
		EMPTY_MINIMAP_BREADCRUMB_TRAIL,
		observeMinimapBreadcrumbTrail,
		type MinimapBreadcrumbHistory,
		type MinimapBreadcrumbTrail,
	} from "./breadcrumb-trail";
	import { drawMinimapBreadcrumbTrail } from "./breadcrumb-renderer";
	import {
		MINIMAP_AUTOMATIC_REANCHOR_DISTANCE_METERS,
		MINIMAP_BREADCRUMB_POLICY,
	} from "./tuning";

	/** One rendered marker's canvas-space interaction geometry. */
	interface BlipHitTarget extends MinimapSelectionHitTarget {
		/** Display label shown while this marker is hovered. */
		readonly name: string;
	}

	/** Last pointer position in viewport space, retained while presentation targets move. */
	interface BlipHoverPoint {
		/** Horizontal pointer coordinate in viewport CSS pixels. */
		readonly clientX: number;
		/** Vertical pointer coordinate in viewport CSS pixels. */
		readonly clientY: number;
	}

	/** Tooltip content and placement relative to the map frame. */
	interface BlipTooltip {
		/** Horizontal tooltip coordinate in map-frame CSS pixels. */
		readonly left: number;
		/** Deduplicated labels for every marker under the pointer. */
		readonly names: readonly string[];
		/** Vertical tooltip coordinate in map-frame CSS pixels. */
		readonly top: number;
	}

	/** Fixed inputs captured at pointer-down so one drag cannot warp as live presentation changes. */
	interface MinimapPanGesture {
		/** Pointer exclusively owning this drag. */
		readonly pointerId: number;
		/** Horizontal viewport coordinate where the drag began. */
		readonly startClientX: number;
		/** Vertical viewport coordinate where the drag began. */
		readonly startClientY: number;
		/** CSS width whose coordinate scale the captured drag uses. */
		readonly canvasWidth: number;
		/** CSS height whose coordinate scale the captured drag uses. */
		readonly canvasHeight: number;
		/** Subject identity and position that arm automatic re-anchoring. */
		readonly subject: MinimapSubject;
		/** Complete starting view from which total pointer displacement is projected. */
		readonly view: MapViewParameters;
	}

	/** Subject projection shared by the canvas cone and SVG anchor chrome. */
	interface ProjectedMinimapSubject {
		/** Subject origin in the current map's clip space. */
		readonly point: readonly [number, number];
		/** Camera bearing relative to the map's screen-up direction. */
		readonly cameraBearingRadians: number;
	}

	interface Props {
		/**
		 * Pull every presentation-rate input in one snapshot.
		 *
		 * This is deliberately imperative. The scene must not schedule Svelte work just because a
		 * camera or entity moved; overlays pull at display cadence and the WebGL map pulls at its cap.
		 */
		readonly readFrame: () => MinimapFrame;
		/** Session-owned clear action; null in modes without navigation intent. */
		readonly onClearWaypoint: (() => void) | null;
		readonly viewState: MinimapState;
		/** Whether shell-owned placement and sizing controls are currently available. */
		readonly editable: boolean;
		/** Shell-owned minimum editable diameter in logical UI units. */
		readonly minSize: number;
		/** Shell-authored resize limits; null preserves unrestricted Explorer placement. */
		readonly resizeBounds: MinimapResizeBounds | null;
		/** Whether editing exposes the resize handle, independently of moving. */
		readonly resizable: boolean;
		/** Explicit move/resize intent; zoom never publishes geometry. */
		readonly onGeometryChange: (geometry: MinimapGeometry) => void;
		/** Map zoom changes are independent of saved HUD placement. */
		readonly onViewDiametersChange: (
			diameters: MinimapState["viewDiameters"],
		) => void;
		/** Apply one completed marker click, or clear selection for an empty click. */
		readonly onSelectEntity: (guid: number | null) => void;
		/** Let the mode-owned notice surface confirm a successful clipboard write. */
		readonly onCoordinatesCopied?: () => void;
		/** Mode-owned information alongside the shared coordinate readout. */
		readonly coordinateDetails?: Snippet;
		/** App-owned launcher controls; minimap owns only layout. */
		readonly actions?: Snippet;
		/** Complete below-disc footprint, consumed by client placement and anchoring. */
		readonly onFooterExtentChange?: (extent: MinimapFooterExtent) => void;
	}

	const minimapId = $props.id();
	const panelStack = useHudPanelStack();
	const minimapZIndex = $derived(
		panelStack?.zIndexOf("minimap") ?? UI_LAYERS.hudPanel,
	);
	function promoteIfEditable(): void {
		if (editable) panelStack?.promote("minimap");
	}
	const {
		readFrame,
		onClearWaypoint,
		viewState,
		editable,
		minSize,
		resizeBounds,
		resizable,
		onGeometryChange,
		onViewDiametersChange,
		onSelectEntity,
		onCoordinatesCopied,
		coordinateDetails,
		actions,
		onFooterExtentChange,
	}: Props = $props();
	let minimapElement: HTMLElement;
	let markers: Readonly<Record<MinimapIconCategory, MinimapMarker>> | null =
		null;
	let selectionReticleElement: HTMLDivElement;
	let waypointMarker: SVGGElement;
	let waypointPointer: SVGGElement;
	let waypointRow: HTMLButtonElement;
	let waypointReadout: HTMLSpanElement;

	/** Apply only presentation from this frame; no entity-selection or terrain involvement. */
	function drawWaypoint(
		frame: MinimapFrame,
		overlay: ProjectedMapView | null,
	): void {
		const display = frame.waypoint;
		const hidden = display === null;
		if (waypointRow.hidden !== hidden) waypointRow.hidden = hidden;
		const text =
			display === null
				? ""
				: display.kind === "guiding"
					? `${display.target.label} · ${formatWaypointDistance(display.distanceMeters)}`
					: display.target.label;
		if (waypointReadout.textContent !== text)
			waypointReadout.textContent = text;
		const title =
			display === null
				? "Clear waypoint"
				: `Clear waypoint: ${display.target.label}`;
		if (waypointRow.title !== title) waypointRow.title = title;
		setAttributeIfChanged(
			waypointRow,
			"aria-description",
			display === null ? "Waypoint" : text,
		);
		const point =
			display === null || display.kind === "paused" || overlay === null
				? null
				: projectMapWorldPoint(
						overlay.worldToClip,
						overlay.view,
						display.target.position.x,
						display.target.position.z,
					);
		// Geographic visibility belongs to the viewed map, including its current pan and zoom.
		const showMarker = point !== null && Math.hypot(point[0], point[1]) <= 1;
		const showPointer =
			overlay !== null &&
			point !== null &&
			!showMarker &&
			display?.kind === "guiding";
		waypointMarker.style.display = showMarker ? "" : "none";
		waypointPointer.style.display = showPointer ? "" : "none";
		if (showMarker) {
			setAttributeIfChanged(
				waypointMarker,
				"transform",
				`translate(${point[0] * DISC_RADIUS} ${-point[1] * DISC_RADIUS})`,
			);
		} else if (showPointer) {
			const pointerBearingRadians =
				display.bearingRadians - mapUpHeadingRadians(overlay.view);
			setAttributeIfChanged(
				waypointPointer,
				"transform",
				`rotate(${(pointerBearingRadians * 180) / Math.PI})`,
			);
		}
	}

	function clearWaypoint(): void {
		if (onClearWaypoint === null)
			throw new Error("Waypoint clear action is unavailable.");
		onClearWaypoint();
	}

	/** No faster than this; only the expensive WebGL map picture is cadence-limited. */
	const MINIMUM_GPU_FRAME_INTERVAL_MS = 1000 / 30;

	let mapCanvas = $state<HTMLCanvasElement | null>(null);
	let overlayCanvas = $state<HTMLCanvasElement | null>(null);
	let northGroup = $state<SVGGElement | null>(null);
	let northOrnamentElement = $state<HTMLDivElement | null>(null);
	let freeAnchorElement = $state<SVGCircleElement | null>(null);
	let locationRowElement = $state<HTMLDivElement | null>(null);
	let coordinatesElement = $state<HTMLButtonElement | null>(null);
	let coordinateSeparatorElement = $state<HTMLSpanElement | null>(null);
	/** Clipboard failures are cold user-action feedback, independent of the map frame. */
	let clipboardError = $state<string | null>(null);
	let footerElement = $state<HTMLDivElement | null>(null);
	let tooltip = $state<BlipTooltip | null>(null);
	/** Cold markup projection; cursor-rate pan coordinates remain in imperative `minimapPanState`. */
	let minimapDetached = $state(false);
	let renderer: MapRenderer | null = null;
	let rendererSource: MinimapFrame["source"] = null;
	let blipHitTargets: readonly BlipHitTarget[] = [];
	let blipHoverPoint: BlipHoverPoint | null = null;
	let minimapPanState: MinimapPanState = ANCHORED_MINIMAP_PAN_STATE;
	let minimapPanGesture: MinimapPanGesture | null = null;
	let breadcrumbTrail: MinimapBreadcrumbTrail = EMPTY_MINIMAP_BREADCRUMB_TRAIL;
	let markerRevision = 0;
	type MinimapCanvasDrawState = {
		/** Revisions are local to one runtime and may restart after replacement. */
		readonly source: MinimapFrame["source"];
		readonly anchorX: number | null;
		readonly anchorY: number | null;
		readonly anchorZ: number | null;
		readonly anchorHeading: number | null;
		readonly mapUpHeading: number | null;
		readonly landblockId: string | null;
		readonly envCellId: string | null;
		readonly centerX: number | null;
		readonly centerZ: number | null;
		readonly diameter: number | null;
		readonly cameraHeading: number;
		readonly cameraFov: number;
		readonly subjectKind: MinimapSubject["kind"] | null;
		readonly selectedGuid: number | null;
		readonly trackedGuids: ReadonlySet<number> | undefined;
		readonly entityRevision: number | undefined;
		readonly landmarkRevision: number | undefined;
		readonly trailSamples: MinimapBreadcrumbHistory | null;
		readonly markerRevision: number;
		readonly widgetSize: number;
		readonly scale: number;
	};
	let cancelPointerGesture: (() => void) | null = null;
	/** Cold boundary scale controls sampling density; map projection remains in logical units. */
	let drawingScale = 1;
	/** Clipboard promises cannot be cancelled; late completions must not notify a retired shell. */
	let destroyed = false;
	onDestroy(() => {
		destroyed = true;
		cancelPointerGesture?.();
		cancelMinimapPan();
	});

	onMount(() => {
		drawingScale = uiScale(minimapElement);
		const stopTheme = observeUiTheme(minimapElement, () => {
			markers = readMinimapMarkers(minimapElement);
			markerRevision += 1;
		});
		const element = footerElement;
		const observer = new ResizeObserver(() => {
			if (element !== null) {
				const { width, height } = uiLocalSize(element);
				onFooterExtentChange?.({ width, height });
			}
		});
		if (element !== null) observer.observe(element);
		let frameHandle: number | undefined;
		let lastGpuAttemptedAt = Number.NEGATIVE_INFINITY;
		let lastGpuDrawn: MinimapGpuDrawState | null = null;
		let lastCanvasDrawn: MinimapCanvasDrawState | null = null;
		const scaleChanged = () => {
			cancelMinimapPan();
			drawingScale = uiScale(minimapElement);
			lastGpuDrawn = null;
			lastCanvasDrawn = null;
		};
		window.addEventListener(UI_SCALE_CHANGE_EVENT, scaleChanged);
		const step = (now: number): void => {
			frameHandle = window.requestAnimationFrame(step);
			const frame = readFrame();
			breadcrumbTrail = observeMinimapBreadcrumbTrail(
				breadcrumbTrail,
				frame.subject,
				MINIMAP_BREADCRUMB_POLICY,
			);
			if (minimapPanGesture === null) {
				replaceMinimapPanState(
					reanchorMinimapPanAfterSubjectTravel(
						minimapPanState,
						frame.subject,
						MINIMAP_AUTOMATIC_REANCHOR_DISTANCE_METERS,
					),
				);
			}
			const parameters = view(frame);
			const size = discLogicalSize();
			const canvasState = captureCanvasDrawState(frame, parameters);
			const redrawCanvas =
				frame.presentedEntitiesRevision === undefined ||
				frame.landmarkRevision === undefined ||
				!sameCanvasDrawState(lastCanvasDrawn, canvasState);
			drawOverlay(frame, parameters, size, redrawCanvas);
			if (redrawCanvas) lastCanvasDrawn = canvasState;
			const next = captureMinimapGpuDrawState(frame, viewState, parameters);
			if (sameMinimapGpuDrawState(lastGpuDrawn, next)) return;
			if (now - lastGpuAttemptedAt < MINIMUM_GPU_FRAME_INTERVAL_MS) return;
			lastGpuAttemptedAt = now;
			if (
				drawMap(frame, parameters, Math.max(1, Math.round(size * drawingScale)))
			) {
				lastGpuDrawn = next;
			}
		};
		frameHandle = window.requestAnimationFrame(step);
		return () => {
			observer.disconnect();
			window.removeEventListener(UI_SCALE_CHANGE_EVENT, scaleChanged);
			stopTheme();
			if (frameHandle !== undefined) window.cancelAnimationFrame(frameHandle);
			renderer?.destroy();
			renderer = null;
			rendererSource = null;
		};
	});

	function view(frame: MinimapFrame): MapViewParameters | null {
		const anchor = frame.subject?.anchor;
		if (!anchor) return null;
		return {
			anchor,
			center: minimapPanCenter(minimapPanState, frame.subject),
			orientation: viewState.orientation,
			viewDiameter: clampMapViewDiameter(
				minimapViewDiameter(viewState, anchor),
			),
		};
	}

	/**
	 * Logical size of the map disc, which is the widget inset by the bezel on both sides.
	 *
	 * The drawn map is square and the disc clips it to a circle, so this is what both canvases are
	 * sampled from at the UI boundary scale. The widget's own size stays the outer diameter, which the resize control changes.
	 */
	function discLogicalSize(): number {
		return Math.max(1, Math.round(viewState.size * (1 - 2 * RIM_FRACTION)));
	}

	/** Capture only values that can alter Canvas2D blips, trail, camera cone, or reticle placement. */
	function captureCanvasDrawState(
		frame: MinimapFrame,
		parameters: MapViewParameters | null,
	): MinimapCanvasDrawState {
		const anchor = parameters?.anchor;
		return {
			source: frame.source,
			anchorX: anchor?.worldX ?? null,
			anchorY: anchor?.worldY ?? null,
			anchorZ: anchor?.worldZ ?? null,
			anchorHeading: anchor?.headingRadians ?? null,
			mapUpHeading:
				parameters === null ? null : mapUpHeadingRadians(parameters),
			landblockId: anchor?.residency?.landblockId ?? null,
			envCellId: anchor?.residency?.envCellId ?? null,
			centerX: parameters?.center.worldX ?? null,
			centerZ: parameters?.center.worldZ ?? null,
			diameter: parameters?.viewDiameter ?? null,
			cameraHeading: frame.cameraHeadingRadians,
			cameraFov: frame.cameraFovRadians,
			subjectKind: frame.subject?.kind ?? null,
			selectedGuid: frame.selectedGuid,
			trackedGuids: frame.trackedGuids,
			entityRevision: frame.presentedEntitiesRevision,
			landmarkRevision: frame.landmarkRevision,
			trailSamples:
				breadcrumbTrail.kind === "tracking" ? breadcrumbTrail.samples : null,
			markerRevision,
			widgetSize: viewState.size,
			scale: drawingScale,
		};
	}

	function sameCanvasDrawState(
		left: MinimapCanvasDrawState | null,
		right: MinimapCanvasDrawState,
	): boolean {
		return (
			left !== null &&
			left.source === right.source &&
			left.anchorX === right.anchorX &&
			left.anchorY === right.anchorY &&
			left.anchorZ === right.anchorZ &&
			left.anchorHeading === right.anchorHeading &&
			left.mapUpHeading === right.mapUpHeading &&
			left.landblockId === right.landblockId &&
			left.envCellId === right.envCellId &&
			left.centerX === right.centerX &&
			left.centerZ === right.centerZ &&
			left.diameter === right.diameter &&
			left.cameraHeading === right.cameraHeading &&
			left.cameraFov === right.cameraFov &&
			left.subjectKind === right.subjectKind &&
			left.selectedGuid === right.selectedGuid &&
			left.trackedGuids === right.trackedGuids &&
			left.entityRevision === right.entityRevision &&
			left.landmarkRevision === right.landmarkRevision &&
			left.trailSamples === right.trailSamples &&
			left.markerRevision === right.markerRevision &&
			left.widgetSize === right.widgetSize &&
			left.scale === right.scale
		);
	}

	/** Draw DOM and 2D overlay work at the display's animation cadence. */
	function drawOverlay(
		frame: MinimapFrame,
		parameters: MapViewParameters | null,
		size: number,
		redrawCanvas: boolean,
	): void {
		const overlay =
			parameters === null ? null : projectMapView(parameters, size, size);
		const subject = frame.subject;
		const projectedSubject: ProjectedMinimapSubject | null =
			overlay === null || subject === null
				? null
				: {
						point: projectMapWorldPoint(
							overlay.worldToClip,
							overlay.view,
							subject.anchor.worldX,
							subject.anchor.worldZ,
						),
						cameraBearingRadians:
							frame.cameraHeadingRadians - mapUpHeadingRadians(overlay.view),
					};
		drawChrome(frame, overlay, projectedSubject);
		if (!redrawCanvas) return;
		if (overlay === null) {
			clearOverlayCanvas();
			return;
		}
		drawCanvasOverlay(frame, overlay, size, projectedSubject);
	}

	/** Draw only the map content that requires WebGL, subject to the 30 Hz cap. */
	function drawMap(
		frame: MinimapFrame,
		parameters: MapViewParameters | null,
		size: number,
	): boolean {
		reconcileRenderer(frame.source);
		const canvas = mapCanvas;
		if (!parameters || !canvas || !frame.source) {
			clearMapCanvas();
			return true;
		}
		if (canvas.width !== size || canvas.height !== size) {
			canvas.width = size;
			canvas.height = size;
		}
		if (!renderer?.render(parameters)) return false;
		return true;
	}

	function reconcileRenderer(source: MinimapFrame["source"]): void {
		if (rendererSource === source) return;
		renderer?.destroy();
		renderer = null;
		rendererSource = source;
		if (source && mapCanvas) renderer = new MapRenderer(mapCanvas, source);
	}

	function clearMapCanvas(): void {
		// Resetting the drawing buffer is the context-neutral way to clear the WebGL map canvas.
		if (mapCanvas) mapCanvas.width = mapCanvas.width;
	}

	function clearOverlayCanvas(): void {
		blipHitTargets = [];
		reconcileBlipHover();
		drawSelectionReticle(null);
		const context = overlayCanvas?.getContext("2d");
		if (overlayCanvas) {
			context?.clearRect(0, 0, overlayCanvas.width, overlayCanvas.height);
		}
	}

	/**
	 * Position the compositor-animated selection reticle without routing hot coordinates through
	 * Svelte or invalidating the dirty-checked 2D blip canvas on every animation frame.
	 */
	function drawSelectionReticle(reticle: MinimapSelectionReticle | null): void {
		const hidden = reticle === null;
		if (selectionReticleElement.hidden !== hidden) {
			selectionReticleElement.hidden = hidden;
		}
		if (reticle === null) return;
		const exactDiscSize = viewState.size * (1 - 2 * RIM_FRACTION);
		const x = ((reticle.clipX + 1) / 2) * exactDiscSize;
		const y = ((1 - reticle.clipY) / 2) * exactDiscSize;
		const transform = `translate3d(${x}px, ${y}px, 0)`;
		if (selectionReticleElement.style.transform !== transform) {
			selectionReticleElement.style.transform = transform;
		}
		if (selectionReticleElement.dataset.sizing !== reticle.sizing) {
			selectionReticleElement.dataset.sizing = reticle.sizing;
		}
	}

	/**
	 * Breadcrumbs, blips, and the camera cone are drawn in 2D above the map rather than in its GL pass.
	 *
	 * They want crisp UI styling and they change for different reasons than geometry does, so
	 * keeping them here lets a future client restyle markers without touching a shader.
	 */
	function drawCanvasOverlay(
		frame: MinimapFrame,
		overlay: ProjectedMapView,
		size: number,
		projectedSubject: ProjectedMinimapSubject | null,
	): void {
		const canvas = overlayCanvas;
		if (!canvas) {
			drawSelectionReticle(null);
			return;
		}
		const pixels = Math.max(1, Math.round(size * drawingScale));
		if (canvas.width !== pixels || canvas.height !== pixels) {
			canvas.width = pixels;
			canvas.height = pixels;
		}
		const context = canvas.getContext("2d");
		if (!context) {
			drawSelectionReticle(null);
			return;
		}
		context.setTransform(pixels / size, 0, 0, pixels / size, 0, 0);
		context.clearRect(0, 0, size, size);
		drawMinimapBreadcrumbTrail(context, breadcrumbTrail, overlay, size);
		const hitTargets: BlipHitTarget[] = [];
		let selectedReticle: MinimapSelectionReticle | null = null;
		const environment = mapEnvironment(overlay.view.anchor);
		for (const blip of selectMapBlips(
			frame.presentedEntities(),
			overlay,
			frame.subject?.kind === "controlled-entity" ? frame.subject.guid : null,
			frame.trackedGuids ?? EMPTY_ALERT_GUIDS,
			frame.landmarkCategory,
		)) {
			if (frame.selectedGuid === blip.guid) {
				selectedReticle = minimapSelectionReticle(blip);
			}
			// Clip space is [-1, 1] with +Y up; canvas pixels run down from the top-left.
			const x = ((blip.clipX + 1) / 2) * size;
			const y = ((1 - blip.clipY) / 2) * size;
			if (isMinimapIconAppearance(blip.appearance)) {
				if (markers === null)
					throw new Error("Minimap markers are not initialized.");
				drawMinimapMarker(context, markers[blip.appearance.category], x, y);
				hitTargets.push({ guid: blip.guid, name: blip.name, x, y });
				continue;
			}
			if (blip.span !== null && blip.appearance.category !== "controlled") {
				const startX = ((blip.span.startX + 1) * size) / 2;
				const startY = ((1 - blip.span.startY) * size) / 2;
				const endX = ((blip.span.endX + 1) * size) / 2;
				const endY = ((1 - blip.span.endY) * size) / 2;
				hitTargets.push({
					guid: blip.guid,
					name: blip.name,
					x: startX,
					y: startY,
					end: { x: endX, y: endY },
				});
				context.save();
				context.lineCap = "round";
				context.beginPath();
				context.moveTo(startX, startY);
				context.lineTo(endX, endY);
				context.lineWidth = MAP_DOOR_THICKNESS_PIXELS + 2;
				context.strokeStyle = "rgba(0, 0, 0, 0.65)";
				context.stroke();
				context.lineWidth = MAP_DOOR_THICKNESS_PIXELS;
				context.strokeStyle = mapBlipFillStyle(
					blip.appearance.category,
					blip.appearance.heightOffsetMeters,
					environment,
				);
				context.stroke();
				context.restore();
				continue;
			}
			hitTargets.push({ guid: blip.guid, name: blip.name, x, y });
			if (blip.appearance.category === "controlled") {
				drawControlledArrow(context, x, y, blip.appearance.headingRadians);
				continue;
			}
			context.beginPath();
			const radius = MAP_BLIP_RADIUS_PIXELS;
			if (blip.appearance.category === "switch") {
				context.moveTo(x, y - radius);
				context.lineTo(x + radius, y);
				context.lineTo(x, y + radius);
				context.lineTo(x - radius, y);
				context.closePath();
			} else {
				context.arc(x, y, radius, 0, Math.PI * 2);
			}
			context.fillStyle = mapBlipFillStyle(
				blip.appearance.category,
				blip.appearance.heightOffsetMeters,
				environment,
			);
			context.fill();
			context.lineWidth = 1;
			context.strokeStyle = "rgba(0, 0, 0, 0.65)";
			context.stroke();
		}
		drawCameraCone(context, projectedSubject, frame.cameraFovRadians, size);
		drawSelectionReticle(selectedReticle);
		blipHitTargets = hitTargets;
		reconcileBlipHover();
	}

	/** Paint the live cone into the existing overlay, avoiding frame-rate SVG layer rebuilding. */
	function drawCameraCone(
		context: CanvasRenderingContext2D,
		subject: ProjectedMinimapSubject | null,
		fovRadians: number,
		size: number,
	): void {
		if (subject === null || Math.hypot(subject.point[0], subject.point[1]) > 1)
			return;
		const x = ((subject.point[0] + 1) * size) / 2;
		const y = ((1 - subject.point[1]) * size) / 2;
		const halfFov = Math.max(0.05, Math.min(Math.PI - 0.05, fovRadians)) / 2;
		const direction = subject.cameraBearingRadians - Math.PI / 2;
		context.beginPath();
		context.moveTo(x, y);
		// A disc diameter reaches its far edge from any visible subject; the disc clips the canvas.
		context.arc(x, y, size, direction - halfFov, direction + halfFov);
		context.closePath();
		context.fillStyle = CAMERA_CONE_FILL;
		context.fill();
	}

	/** Draw the controlled character as an arrowhead pointing along its map-relative heading. */
	function drawControlledArrow(
		context: CanvasRenderingContext2D,
		x: number,
		y: number,
		headingRadians: number,
	): void {
		context.save();
		context.translate(x, y);
		context.rotate(headingRadians);
		context.beginPath();
		context.moveTo(0, -CONTROLLED_ARROW_LENGTH / 2);
		context.lineTo(CONTROLLED_ARROW_HALF_WIDTH, CONTROLLED_ARROW_LENGTH / 2);
		context.lineTo(0, CONTROLLED_ARROW_LENGTH / 4);
		context.lineTo(-CONTROLLED_ARROW_HALF_WIDTH, CONTROLLED_ARROW_LENGTH / 2);
		context.closePath();
		context.fillStyle = MAP_BLIP_FILL_COLORS.controlled;
		context.fill();
		context.lineWidth = 1;
		context.strokeStyle = "rgba(0, 0, 0, 0.7)";
		context.stroke();
		context.restore();
	}

	/** Convert CSS pointer coordinates into canvas pixels before marker hit testing. */
	function showBlipTooltip(event: PointerEvent): void {
		blipHoverPoint = {
			clientX: event.clientX,
			clientY: event.clientY,
		};
		reconcileBlipHover();
	}

	/** Keep hover output valid as either the pointer or presentation-rate markers move. */
	function reconcileBlipHover(): void {
		const hover = blipHoverPoint;
		const canvas = overlayCanvas;
		if (!hover) {
			canvas?.classList.remove("minimap-entity-hovered");
			if (tooltip !== null) tooltip = null;
			return;
		}
		const canvasBounds = canvas?.getBoundingClientRect();
		const frameBounds = canvas
			?.closest(".minimap-frame")
			?.getBoundingClientRect();
		if (
			!canvas ||
			!canvasBounds ||
			!frameBounds ||
			canvasBounds.width <= 0 ||
			canvasBounds.height <= 0
		) {
			canvas?.classList.remove("minimap-entity-hovered");
			if (tooltip !== null) tooltip = null;
			return;
		}
		const canvasX =
			((hover.clientX - canvasBounds.left) * discLogicalSize()) /
			canvasBounds.width;
		const canvasY =
			((hover.clientY - canvasBounds.top) * discLogicalSize()) /
			canvasBounds.height;
		const names = [
			...new Set(
				blipHitTargets
					.filter(
						(target) =>
							minimapTargetDistance(target, canvasX, canvasY) <=
							BLIP_HIT_RADIUS,
					)
					.map((target) => target.name),
			),
		];
		canvas.classList.toggle("minimap-entity-hovered", names.length > 0);
		if (names.length === 0) {
			if (tooltip !== null) tooltip = null;
			return;
		}
		const left = (hover.clientX - frameBounds.left) / uiScale(canvas);
		const top = (hover.clientY - frameBounds.top) / uiScale(canvas);
		if (
			tooltip?.left === left &&
			tooltip.top === top &&
			sameNames(tooltip.names, names)
		) {
			return;
		}
		tooltip = {
			left,
			names,
			top,
		};
	}

	function clearBlipTooltip(): void {
		blipHoverPoint = null;
		reconcileBlipHover();
	}

	function sameNames(
		left: readonly string[],
		right: readonly string[],
	): boolean {
		return (
			left.length === right.length &&
			left.every((name, index) => name === right[index])
		);
	}

	/**
	 * Update compass chrome from the same snapshot as the canvases, outside Svelte reactivity.
	 *
	 * North turns opposite whichever bearing currently points up the map (zero when north-up).
	 */
	function drawChrome(
		frame: MinimapFrame,
		overlay: ProjectedMapView | null,
		projectedSubject: ProjectedMinimapSubject | null,
	): void {
		drawWaypoint(frame, overlay);
		const subjectX = (projectedSubject?.point[0] ?? 0) * DISC_RADIUS;
		const subjectY = -(projectedSubject?.point[1] ?? 0) * DISC_RADIUS;
		if (northGroup || northOrnamentElement) {
			const rotation =
				overlay !== null
					? (-mapUpHeadingRadians(overlay.view) * 180) / Math.PI
					: 0;
			if (northGroup) {
				setAttributeIfChanged(northGroup, "transform", `rotate(${rotation})`);
			}
			if (northOrnamentElement) {
				const transform = `rotate(${rotation}deg)`;
				if (northOrnamentElement.style.transform !== transform) {
					northOrnamentElement.style.transform = transform;
				}
			}
		}
		if (freeAnchorElement) {
			freeAnchorElement.style.display =
				frame.subject?.kind === "free-camera" ? "" : "none";
			setAttributeIfChanged(freeAnchorElement, "cx", String(subjectX));
			setAttributeIfChanged(freeAnchorElement, "cy", String(subjectY));
		}
		const showCoordinates = overlay !== null && frame.surfaceMapEligible;
		if (!showCoordinates && clipboardError !== null) clipboardError = null;
		if (locationRowElement) {
			const hideRow = !showCoordinates && !coordinateDetails;
			if (locationRowElement.hidden !== hideRow)
				locationRowElement.hidden = hideRow;
		}
		if (coordinateSeparatorElement) {
			const hideSeparator = !showCoordinates;
			if (coordinateSeparatorElement.hidden !== hideSeparator)
				coordinateSeparatorElement.hidden = hideSeparator;
		}
		if (coordinatesElement) {
			const hideCoordinates = !showCoordinates;
			if (coordinatesElement.hidden !== hideCoordinates)
				coordinatesElement.hidden = hideCoordinates;
			if (coordinatesElement.disabled !== hideCoordinates)
				coordinatesElement.disabled = hideCoordinates;
			const coordinates = showCoordinates
				? formatWorldMapCoordinates({
						x: overlay.view.center.worldX,
						z: overlay.view.center.worldZ,
					})
				: "";
			if (coordinatesElement.textContent !== coordinates)
				coordinatesElement.textContent = coordinates;
			setAttributeIfChanged(
				coordinatesElement,
				"aria-label",
				coordinates === ""
					? "Copy minimap coordinates"
					: `Copy minimap coordinates: ${coordinates}`,
			);
		}
	}

	/** Copy the displayed snapshot so movement during the write cannot change its meaning. */
	async function copyCoordinates(text: string): Promise<void> {
		clipboardError = null;
		try {
			await navigator.clipboard.writeText(text);
		} catch (error) {
			if (destroyed) return;
			clipboardError = `Clipboard write failed: ${error instanceof Error ? error.message : String(error)}`;
			return;
		}
		if (!destroyed) onCoordinatesCopied?.();
	}

	function beginMinimapPan(event: PointerEvent): void {
		if (event.button !== 0) return;
		const frame = readFrame();
		const parameters = view(frame);
		const subject = frame.subject;
		const canvas = overlayCanvas;
		const bounds = canvas?.getBoundingClientRect();
		if (
			parameters === null ||
			subject === null ||
			canvas === null ||
			bounds === undefined ||
			bounds.width <= 0 ||
			bounds.height <= 0
		) {
			return;
		}
		event.preventDefault();
		event.stopPropagation();
		clearBlipTooltip();
		minimapPanGesture = {
			canvasHeight: bounds.height,
			canvasWidth: bounds.width,
			pointerId: event.pointerId,
			startClientX: event.clientX,
			startClientY: event.clientY,
			subject,
			view: parameters,
		};
		canvas.setPointerCapture(event.pointerId);
	}

	function moveMapPointer(event: PointerEvent): void {
		const gesture = minimapPanGesture;
		if (gesture === null || gesture.pointerId !== event.pointerId) {
			showBlipTooltip(event);
			return;
		}
		event.preventDefault();
		event.stopPropagation();
		const deltaX = event.clientX - gesture.startClientX;
		const deltaY = event.clientY - gesture.startClientY;
		if (Math.hypot(deltaX, deltaY) <= MINIMAP_PAN_DRAG_THRESHOLD_PIXELS) return;
		replaceMinimapPanState(
			detachMinimapPan(
				mapCenterAfterCanvasDrag(
					gesture.view,
					gesture.canvasWidth,
					gesture.canvasHeight,
					deltaX,
					deltaY,
				),
				gesture.subject,
			),
		);
	}

	function endMinimapPan(event: PointerEvent): void {
		const gesture = minimapPanGesture;
		if (gesture?.pointerId !== event.pointerId) return;
		const dragged =
			Math.hypot(
				event.clientX - gesture.startClientX,
				event.clientY - gesture.startClientY,
			) > MINIMAP_PAN_DRAG_THRESHOLD_PIXELS;
		if (dragged) moveMapPointer(event);
		minimapPanGesture = null;
		const canvas = overlayCanvas;
		if (canvas?.hasPointerCapture(event.pointerId)) {
			canvas.releasePointerCapture(event.pointerId);
		}
		if (!dragged) onSelectEntity(closestBlipGuid(event.clientX, event.clientY));
		if (canvas?.matches(":hover")) showBlipTooltip(event);
	}

	function cancelMinimapPan(): void {
		const gesture = minimapPanGesture;
		minimapPanGesture = null;
		if (gesture && overlayCanvas?.hasPointerCapture(gesture.pointerId))
			overlayCanvas.releasePointerCapture(gesture.pointerId);
	}

	function cancelMinimapPointer(event: PointerEvent): void {
		if (minimapPanGesture?.pointerId === event.pointerId) cancelMinimapPan();
	}

	function closestBlipGuid(clientX: number, clientY: number): number | null {
		const canvas = overlayCanvas;
		if (canvas === null) return null;
		const bounds = canvas.getBoundingClientRect();
		if (bounds.width <= 0 || bounds.height <= 0) return null;
		const x = ((clientX - bounds.left) * discLogicalSize()) / bounds.width;
		const y = ((clientY - bounds.top) * discLogicalSize()) / bounds.height;
		return closestMinimapSelectionGuid(blipHitTargets, x, y, BLIP_HIT_RADIUS);
	}

	function replaceMinimapPanState(state: MinimapPanState): void {
		if (minimapPanState === state) return;
		minimapPanState = state;
		const detached = state.kind === "detached";
		if (minimapDetached !== detached) minimapDetached = detached;
	}

	function resetMinimapPan(event: MouseEvent): void {
		event.stopPropagation();
		replaceMinimapPanState(ANCHORED_MINIMAP_PAN_STATE);
	}

	function beginDrag(event: PointerEvent): void {
		if (event.button !== 0) return;
		event.preventDefault();
		event.stopPropagation();
		const scale = pointerUiScale(event);
		const startX = event.clientX;
		const startY = event.clientY;
		const { left, top } = viewState;
		cancelPointerGesture?.();
		cancelPointerGesture = trackUiPointerGesture(
			window,
			event.pointerId,
			(moved) => {
				onGeometryChange({
					size: viewState.size,
					left: left + (moved.clientX - startX) / scale,
					top: top + (moved.clientY - startY) / scale,
				});
			},
		);
	}

	function beginResize(event: PointerEvent, edges: ResizeEdges): void {
		if (event.button !== 0) return;
		event.preventDefault();
		event.stopPropagation();
		const scale = pointerUiScale(event);
		const startX = event.clientX;
		const startY = event.clientY;
		const start = viewState;
		const bounds = resizeBounds;
		cancelPointerGesture?.();
		cancelPointerGesture = trackUiPointerGesture(
			window,
			event.pointerId,
			(moved) => {
				onGeometryChange(
					resizeMinimapBounds(
						start,
						minSize,
						(moved.clientX - startX) / scale,
						(moved.clientY - startY) / scale,
						edges,
						bounds,
					),
				);
			},
		);
	}

	function zoom(event: WheelEvent): void {
		event.preventDefault();
		// Multiplicative so each notch covers the same proportion at every scale.
		changeZoom(event.deltaY > 0 ? ZOOM_FACTOR : 1 / ZOOM_FACTOR);
	}

	function changeZoom(factor: number): void {
		const frame = readFrame();
		const anchor = frame.subject?.anchor ?? null;
		const environment = mapEnvironment(anchor);
		onViewDiametersChange({
			...viewState.viewDiameters,
			[environment]: clampMapViewDiameter(
				minimapViewDiameter(viewState, anchor) * factor,
			),
		});
	}
</script>

<svelte:window onblur={cancelMinimapPan} />

<section
	bind:this={minimapElement}
	class="minimap ui-theme"
	style:--minimap-north-face={`url(#${minimapId}-north-gold)`}
	class:ui-layout-editable={editable}
	style:left={`${viewState.left}px`}
	style:top={`${viewState.top}px`}
	style:width={`${viewState.size}px`}
	style:height={`${viewState.size}px`}
	style:z-index={minimapZIndex}
	style:--map-rim={`${RIM_FRACTION * 100}%`}
	aria-label="Minimap"
	onpointerdowncapture={promoteIfEditable}
>
	<!--
		The round frame owns wheel zoom. Outside it, layout controls and the coordinates take input;
		the remaining square corners stay transparent to the scene behind.
	-->
	<div
		class="minimap-frame ui-hud-surface"
		role="toolbar"
		aria-label="Minimap frame"
		tabindex="-1"
		onwheel={zoom}
	>
		<div class="minimap-disc">
			<canvas bind:this={mapCanvas} class="minimap-canvas minimap-map-canvas"
			></canvas>
			<canvas
				bind:this={overlayCanvas}
				class="minimap-canvas minimap-overlay-canvas"
				onpointerdown={beginMinimapPan}
				onpointermove={moveMapPointer}
				onpointerup={endMinimapPan}
				onpointercancel={cancelMinimapPointer}
				onlostpointercapture={cancelMinimapPointer}
				onpointerleave={clearBlipTooltip}
			></canvas>
			<div
				bind:this={selectionReticleElement}
				class="minimap-selection-reticle"
				hidden
				aria-hidden="true"
			>
				<div class="minimap-selection-reticle-pulse">
					<div class="minimap-selection-reticle-spin">
						<MinimapSelectionReticleIcon />
					</div>
				</div>
			</div>
		</div>
		<!-- Optional theme-owned north crest shares the compass rotation via CSS background. -->
		<div
			bind:this={northOrnamentElement}
			class="minimap-north-ornament"
			aria-hidden="true"
		></div>
		<svg class="minimap-compass" viewBox="-100 -100 200 200" aria-hidden="true">
			<defs>
				<!-- Optional metal face; per-instance IDs keep separate minimaps independent. -->
				<linearGradient
					id={`${minimapId}-north-gold`}
					x1="0"
					y1="0"
					x2="0"
					y2="1"
				>
					<stop class="minimap-north-gold-light" offset="0" />
					<stop class="minimap-north-gold-mid" offset="0.45" />
					<stop class="minimap-north-gold-dark" offset="1" />
				</linearGradient>
				<clipPath id="minimap-disc-clip">
					<circle cx="0" cy="0" r={DISC_RADIUS} />
				</clipPath>
			</defs>
			<g bind:this={northGroup}>
				{#each [["N", 0], ["E", 90], ["S", 180], ["W", 270]] as const as [label, degrees]}
					<text
						class="minimap-cardinal"
						class:minimap-cardinal-north={degrees === 0}
						x="0"
						y={-CARDINAL_RADIUS}
						transform={`rotate(${degrees})`}>{label}</text
					>
				{/each}
			</g>
			<g clip-path="url(#minimap-disc-clip)">
				<g
					bind:this={waypointMarker}
					class="minimap-waypoint-marker ui-waypoint-marker"
					style:display="none"><MapWaypointPinIcon /></g
				>
			</g>
			<g
				bind:this={waypointPointer}
				class="minimap-waypoint-pointer"
				style:display="none"
			>
				<g transform={`translate(0 ${-DISC_RADIUS})`}
					><MapWaypointDirectionIcon /></g
				>
			</g>
			<!-- Free-camera explorer mode has an anchor but no controlled character. -->
			<circle
				bind:this={freeAnchorElement}
				class="minimap-free-anchor"
				clip-path="url(#minimap-disc-clip)"
				cx="0"
				cy="0"
				r="3.5"
			/>
		</svg>
		<button
			type="button"
			class="minimap-zoom-in minimap-rim-button ui-button ui-icon-button ui-minimap-button"
			onclick={() => changeZoom(1 / ZOOM_FACTOR)}
			aria-label="Zoom minimap in"
			title="Zoom minimap in"><ZoomInIcon /></button
		>
		<button
			type="button"
			class="minimap-zoom-out minimap-rim-button ui-button ui-icon-button ui-minimap-button"
			onclick={() => changeZoom(ZOOM_FACTOR)}
			aria-label="Zoom minimap out"
			title="Zoom minimap out"><ZoomOutIcon /></button
		>
		{#if minimapDetached}
			<button
				type="button"
				class="minimap-reset minimap-rim-button ui-button ui-icon-button ui-minimap-button"
				onclick={resetMinimapPan}
				aria-label="Re-anchor minimap"
				title="Re-anchor minimap"
			>
				<MinimapResetIcon />
			</button>
		{/if}
		{#if actions}<div class="minimap-actions">{@render actions()}</div>{/if}
		{#if tooltip}
			<div
				class="minimap-tooltip ui-tooltip"
				role="tooltip"
				style:left={`${tooltip.left}px`}
				style:top={`${tooltip.top}px`}
			>
				{tooltip.names.join(", ")}
			</div>
		{/if}
	</div>
	{#if editable}
		<LayoutControls
			label="minimap"
			resize={resizable ? "both" : "none"}
			onmove={beginDrag}
			onresize={beginResize}
		/>
	{/if}
	<div bind:this={footerElement} class="minimap-footer">
		<div
			bind:this={locationRowElement}
			class="minimap-location-row ui-hud-group"
			hidden={!coordinateDetails}
		>
			<button
				bind:this={coordinatesElement}
				type="button"
				class="minimap-coordinates ui-hud-control ui-readout"
				disabled
				hidden
				aria-label="Copy minimap coordinates"
				title="Copy coordinates"
				onclick={(event) => copyCoordinates(event.currentTarget.innerText)}
			></button>
			{#if coordinateDetails}
				<span bind:this={coordinateSeparatorElement} aria-hidden="true" hidden
					>•</span
				>
				{@render coordinateDetails()}
			{/if}
		</div>
		{#if clipboardError !== null}
			<span class="minimap-copy-error ui-error" role="status"
				>{clipboardError}</span
			>
		{/if}
		<button
			bind:this={waypointRow}
			type="button"
			class="minimap-waypoint-row ui-readout ui-hud-control"
			aria-label="Clear waypoint"
			onclick={clearWaypoint}
			hidden
		>
			<MapWaypointPinIcon />
			<span bind:this={waypointReadout}></span>
			<span aria-hidden="true">×</span>
		</button>
	</div>
</section>

<style>
	@layer components {
		.minimap {
			position: absolute;
			z-index: 10;
			/* Interactive surfaces and controls take input; unused corners belong to the scene. */
			pointer-events: none;
			user-select: none;
		}
		.minimap.ui-layout-editable {
			pointer-events: auto;
		}

		.minimap-frame {
			position: relative;
			width: 100%;
			height: 100%;
			border-radius: 50%;
			background: var(--_ui-hud-background-color);
			pointer-events: auto;
		}

		.minimap-disc {
			position: absolute;
			inset: var(--map-rim);
			overflow: hidden;
			border-radius: 50%;
			background: var(--ui-color-well);
			cursor: grab;
			touch-action: none;
		}

		.minimap-disc:active {
			cursor: grabbing;
		}

		/* Hover shares marker hit testing; an active pan keeps the inherited grabbing cursor. */
		.minimap-disc:not(:active)
			.minimap-overlay-canvas:global(.minimap-entity-hovered) {
			cursor: pointer;
		}

		.minimap-canvas {
			position: absolute;
			inset: 0;
			width: 100%;
			height: 100%;
		}

		.minimap-selection-reticle {
			--_reticle-size: var(--ui-minimap-selection-size);
			position: absolute;
			top: 0;
			left: 0;
			width: 0;
			height: 0;
			pointer-events: none;
		}
		.minimap-selection-reticle:global([data-sizing="icon"]) {
			--_reticle-size: var(--ui-minimap-selection-icon-size);
		}
		.minimap-selection-reticle-pulse {
			position: absolute;
			top: 0;
			left: 0;
			width: 0;
			height: 0;
			animation: minimap-selection-pulse
				var(--ui-minimap-selection-pulse-duration) ease-in-out infinite;
		}
		.minimap-selection-reticle-spin {
			position: absolute;
			top: calc(var(--_reticle-size) / -2);
			left: calc(var(--_reticle-size) / -2);
			width: var(--_reticle-size);
			height: var(--_reticle-size);
			filter: drop-shadow(
				0 0 var(--ui-minimap-selection-glow-blur)
					var(--ui-minimap-selection-glow-color)
			);
			animation: minimap-selection-spin
				var(--ui-minimap-selection-spin-duration) linear infinite;
		}
		@keyframes minimap-selection-spin {
			to {
				transform: rotate(360deg);
			}
		}
		@keyframes minimap-selection-pulse {
			0%,
			100% {
				transform: scale(1);
			}
			50% {
				transform: scale(var(--ui-minimap-selection-pulse-scale));
			}
		}
		@media (prefers-reduced-motion: reduce) {
			.minimap-selection-reticle-pulse,
			.minimap-selection-reticle-spin {
				animation: none;
			}
		}

		.minimap-compass {
			position: absolute;
			inset: 0;
			width: 100%;
			height: 100%;
			/* Cardinal letters are drawn past the viewBox on purpose; see CARDINAL_RADIUS. */
			overflow: visible;
			pointer-events: none;
			/* Isolate compass SVG on its own composited layer so canvas repaints beneath cannot re-snap filtered cardinal glyphs. */
			isolation: isolate;
			transform: translateZ(0);
		}

		.minimap-cardinal {
			fill: var(--ui-color-text);
			font-family: var(--ui-font-heading);
			font-size: 18px;
			font-weight: bold;
			text-anchor: middle;
			dominant-baseline: central;
			text-rendering: geometricPrecision;
			/* Outline protects cardinal readability over map imagery. */
			paint-order: stroke;
			stroke: rgb(0 0 0 / 0.85);
			stroke-width: 2.2px;
			filter: drop-shadow(0 1px 0 rgb(0 0 0 / 0.9));
		}

		.minimap-north-ornament {
			/* Base retains its simple cardinal letters; themes reveal and paint their own asset. */
			display: none;
			position: absolute;
			inset: -15%;
			pointer-events: none;
			transform-origin: center;
		}

		.minimap-cardinal-north {
			fill: var(--ui-color-accent);
		}

		.minimap-free-anchor {
			fill: rgb(150 220 150 / 0.95);
			stroke: rgb(0 0 0 / 0.7);
			stroke-width: 1;
		}

		.minimap-tooltip {
			position: absolute;
			z-index: 2;
			max-width: 180px;
			line-height: 1.25;
			text-align: center;
			white-space: normal;
			pointer-events: none;
			transform: translate(-50%, calc(-100% - 8px));
		}

		.minimap-rim-button {
			position: absolute;
			transform: translate(-50%, -50%);
			cursor: pointer;
		}
		.minimap-zoom-in,
		.minimap-zoom-out {
			/* Keep a 4px gap between circular buttons along the diagonal rim tangent. */
			--zoom-offset: calc((var(--ui-minimap-button-size) + 4px) * 0.353553);
		}
		.minimap-zoom-in {
			top: calc(85.355% - var(--zoom-offset));
			left: calc(85.355% + var(--zoom-offset));
		}
		.minimap-zoom-out {
			top: calc(85.355% + var(--zoom-offset));
			left: calc(85.355% - var(--zoom-offset));
		}
		.minimap-reset {
			/* Top-right diagonal rim position, clear of the cardinal labels. */
			top: 14.645%;
			left: 85.355%;
			cursor: pointer;
		}

		.minimap-footer {
			position: absolute;
			top: 100%;
			left: 50%;
			padding-top: 10px;
			display: flex;
			flex-direction: column;
			align-items: center;
			gap: 4px;
			transform: translateX(-50%);
		}

		.minimap-location-row {
			display: flex;
			align-items: center;
			white-space: nowrap;
		}
		.minimap-location-row[hidden] {
			display: none;
		}
		.minimap-actions {
			/* Bottom-left diagonal rim position, clear of the cardinal labels. */
			position: absolute;
			top: 85.355%;
			left: 14.645%;
			transform: translate(-50%, -50%);
			pointer-events: auto;
		}
		.minimap-coordinates {
			pointer-events: auto;
			padding: 4px 10px;
			font-variant-numeric: tabular-nums;
			line-height: 1.15;
			white-space: nowrap;
		}
		.minimap-waypoint-row {
			display: flex;
			align-items: center;
			gap: 6px;
			white-space: nowrap;
			font-variant-numeric: tabular-nums;
			pointer-events: auto;
		}
		.minimap-waypoint-row[hidden] {
			display: none;
		}
		.minimap-copy-error {
			max-width: 240px;
		}
	}
</style>
