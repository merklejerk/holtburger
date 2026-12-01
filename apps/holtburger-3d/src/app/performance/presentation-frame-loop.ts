import type { StartPresentationFrameLoop } from "../../lib/game/presentation-frame-loop";
import { SHARED_GRAPHICS_DEFAULTS } from "../settings/shared-settings-contract";

/** Convert a validated background FPS setting into its minimum frame interval (0 = unlimited). */
function backgroundFrameIntervalMs(limitFps: number | null): number {
	return limitFps === null ? 0 : 1_000 / limitFps;
}

/** Default maximum presentation cadence while the app window lacks focus. */
export const BACKGROUND_FRAME_INTERVAL_MS = backgroundFrameIntervalMs(
	SHARED_GRAPHICS_DEFAULTS.backgroundFrameRateLimit,
);

/**
 * Fallback frame interval used only when the compositor stops delivering `requestAnimationFrame`
 * (for example while the window is fully occluded or minimized on Wayland). Keeps portal-space
 * world-reveal acknowledgements and pending screenshot captures alive at a low background rate.
 */
export const OCCLUDED_FRAME_FALLBACK_INTERVAL_MS = 250;

/**
 * Create a presentation frame loop whose background FPS cap is read live on every frame.
 *
 * Read the live surface and background intervals and apply the stricter limit.
 * Gate before any presentation work, preserving update/draw ordering. Keep requesting browser
 * frames so focus recovery takes effect on the next available frame without another event owner.
 * Re-arm through an ordinary task: Chromium can continuously prioritize uncapped compositor
 * frames during pointer drags, starving host-message delivery if we immediately request another
 * frame. The task boundary lets world updates run without capping frames or moving drawing out of
 * requestAnimationFrame. When a compositor withholds `requestAnimationFrame` on an occluded or
 * minimized window, a low-rate timeout watchdog drives fallback ticks so portal-space transitions
 * and screenshot requests never hang.
 */
export function createPresentationFrameLoop(
	backgroundFrameRateLimit: () => number | null,
): StartPresentationFrameLoop {
	return (frame, minimumFrameIntervalMs) => {
		let stopped = false;
		let frameHandle: number | null = null;
		let fallbackTimer: ReturnType<typeof globalThis.setTimeout> | null = null;
		let previousFrameTimeMs: number | null = null;
		let phaseTimeMs: number | null = null;
		const clearFallbackTimer = (): void => {
			if (fallbackTimer !== null) {
				globalThis.clearTimeout(fallbackTimer);
				fallbackTimer = null;
			}
		};
		const currentIntervalMs = (): number =>
			Math.max(
				minimumFrameIntervalMs(),
				document.hasFocus()
					? 0
					: backgroundFrameIntervalMs(backgroundFrameRateLimit()),
			);
		const requestNextFrame = (): void => {
			// Stop may run after a frame posts this task but before the task is dispatched.
			if (stopped) return;
			frameHandle = window.requestAnimationFrame(step);
			clearFallbackTimer();
			// Never read reactive cadence getters synchronously here: callers may invoke start()
			// inside a Svelte $effect, and reading $state during setup would subscribe the WebGL2
			// owner to unrelated settings updates. Defer cadence reads to frame/fallback execution.
			const armedAtMs = performance.now();
			const onFallbackTimeout = (): void => {
				fallbackTimer = null;
				if (stopped) return;
				const nowMs = performance.now();
				const requiredDelayMs = Math.max(
					OCCLUDED_FRAME_FALLBACK_INTERVAL_MS,
					currentIntervalMs(),
				);
				const remainingMs = armedAtMs + requiredDelayMs - nowMs;
				if (remainingMs > 0) {
					fallbackTimer = globalThis.setTimeout(onFallbackTimeout, remainingMs);
					return;
				}
				if (frameHandle !== null) {
					window.cancelAnimationFrame(frameHandle);
					frameHandle = null;
				}
				step(nowMs);
			};
			fallbackTimer = globalThis.setTimeout(
				onFallbackTimeout,
				OCCLUDED_FRAME_FALLBACK_INTERVAL_MS,
			);
		};
		const step = (timeMs: number): void => {
			frameHandle = null;
			clearFallbackTimer();
			if (stopped) return;
			const intervalMs = currentIntervalMs();
			// Repeated display timestamps have no new elapsed time. Keep scheduling, but do not
			// advance presentation or cadence consumers twice for that same timestamp.
			if (
				timeMs !== previousFrameTimeMs &&
				(phaseTimeMs === null || timeMs - phaseTimeMs >= intervalMs)
			) {
				previousFrameTimeMs = timeMs;
				const nextPhaseMs =
					phaseTimeMs === null || intervalMs <= 0
						? timeMs
						: phaseTimeMs + intervalMs;
				// Carry fractional vblank remainder forward so non-divisor targets (e.g. 60 FPS on
				// 144 Hz) hit their average rate, while snapping to wall time after a stall so
				// missed frames are never replayed in a burst.
				phaseTimeMs = timeMs - nextPhaseMs >= intervalMs ? timeMs : nextPhaseMs;
				frame(timeMs);
			}
			if (!stopped)
				void window.scheduler
					.postTask(requestNextFrame, { priority: "user-visible" })
					.catch((error: unknown) => window.reportError(error));
		};
		requestNextFrame();
		return () => {
			stopped = true;
			clearFallbackTimer();
			if (frameHandle !== null) window.cancelAnimationFrame(frameHandle);
			frameHandle = null;
		};
	};
}

/** Default presentation frame loop using the baseline background frame rate limit. */
export const startPresentationFrameLoop: StartPresentationFrameLoop =
	createPresentationFrameLoop(
		() => SHARED_GRAPHICS_DEFAULTS.backgroundFrameRateLimit,
	);
