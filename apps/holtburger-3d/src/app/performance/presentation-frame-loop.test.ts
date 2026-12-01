import { afterEach, describe, expect, it, vi } from "vitest";
import { createFrameRateSampler } from "./frame-rate-sampler";
import {
	BACKGROUND_FRAME_INTERVAL_MS,
	createPresentationFrameLoop,
	OCCLUDED_FRAME_FALLBACK_INTERVAL_MS,
	startPresentationFrameLoop,
} from "./presentation-frame-loop";

/** Independently driven browser frame/task queues, focus, and timestamps. */
function browserFrames(focused: boolean) {
	let hasFocus = focused;
	let nextHandle = 0;
	const pending = new Map<number, FrameRequestCallback>();
	const tasks: (() => void)[] = [];
	const reportError = vi.fn();
	const requestAnimationFrame = vi.fn((callback: FrameRequestCallback) => {
		const handle = ++nextHandle;
		pending.set(handle, callback);
		return handle;
	});
	vi.stubGlobal("document", { hasFocus: () => hasFocus });
	vi.stubGlobal("window", {
		requestAnimationFrame,
		cancelAnimationFrame: (handle: number) => pending.delete(handle),
		reportError,
		scheduler: {
			postTask: (callback: () => void): Promise<void> =>
				new Promise((resolve, reject) => {
					tasks.push(() => {
						try {
							callback();
							resolve();
						} catch (error) {
							reject(error);
						}
					});
				}),
		},
	});
	const runTasks = (): void => {
		for (const task of tasks.splice(0)) task();
	};
	const deliver = (timeMs: number): void => {
		const callbacks = [...pending.values()];
		pending.clear();
		for (const callback of callbacks) callback(timeMs);
	};
	return {
		pending,
		tasks,
		requestAnimationFrame,
		reportError,
		deliver,
		runTasks,
		focus: (value: boolean) => {
			hasFocus = value;
		},
		advance: (timeMs: number) => {
			deliver(timeMs);
			runTasks();
		},
	};
}

afterEach(() => vi.unstubAllGlobals());

describe("presentation frame loop", () => {
	it("delivers every focused browser frame and releases the pending request on stop", () => {
		const browser = browserFrames(true);
		const frame = vi.fn();
		const stop = startPresentationFrameLoop(frame, () => 0);
		const displayInterval = BACKGROUND_FRAME_INTERVAL_MS / 6;
		for (let index = 0; index < 6; index += 1)
			browser.advance(index * displayInterval);
		expect(frame).toHaveBeenCalledTimes(6);
		expect(browser.pending.size).toBe(1);
		stop();
		stop();
		expect(browser.pending.size).toBe(0);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS);
		expect(frame).toHaveBeenCalledTimes(6);
	});

	it("delivers each display timestamp once while continuing to schedule after a duplicate", () => {
		const browser = browserFrames(true);
		const sampler = createFrameRateSampler(BACKGROUND_FRAME_INTERVAL_MS);
		const frame = vi.fn((timeMs: number) =>
			sampler.recordFrame({
				animationFrameTimeMs: timeMs,
				startedAtMs: timeMs,
				workMs: 0,
			}),
		);
		const stop = startPresentationFrameLoop(frame, () => 0);
		browser.advance(0);
		expect(() => browser.advance(0)).not.toThrow();
		expect(frame).toHaveBeenCalledTimes(1);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS);
		expect(frame).toHaveBeenCalledTimes(2);
		expect(browser.pending.size).toBe(1);
		stop();
	});

	it("caps complete background frames without replaying missed frames after a stall", () => {
		const browser = browserFrames(false);
		const frame = vi.fn();
		const stop = startPresentationFrameLoop(frame, () => 0);
		browser.advance(0);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS / 2);
		expect(frame).toHaveBeenCalledTimes(1);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS);
		expect(frame).toHaveBeenLastCalledWith(BACKGROUND_FRAME_INTERVAL_MS);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS * 20);
		expect(frame).toHaveBeenCalledTimes(3);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS * 20.5);
		expect(frame).toHaveBeenCalledTimes(3);
		stop();
	});

	it("applies focus changes on the next browser frame without waiting for the background interval", () => {
		const browser = browserFrames(true);
		const frame = vi.fn();
		const stop = startPresentationFrameLoop(frame, () => 0);
		browser.advance(0);
		browser.focus(false);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS / 4);
		expect(frame).toHaveBeenCalledTimes(1);
		browser.focus(true);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS / 2);
		expect(frame).toHaveBeenCalledTimes(2);
		stop();
	});

	it("combines surface and background limits and reads cadence changes without restarting", () => {
		const browser = browserFrames(true);
		const frame = vi.fn();
		let intervalMs = BACKGROUND_FRAME_INTERVAL_MS / 2;
		const stop = startPresentationFrameLoop(frame, () => intervalMs);
		browser.advance(0);
		browser.advance(intervalMs / 2);
		expect(frame).toHaveBeenCalledTimes(1);
		browser.advance(intervalMs);
		expect(frame).toHaveBeenCalledTimes(2);
		browser.focus(false);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS);
		expect(frame).toHaveBeenCalledTimes(2);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS * 1.5);
		expect(frame).toHaveBeenCalledTimes(3);
		intervalMs = BACKGROUND_FRAME_INTERVAL_MS * 2;
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS * 2.5);
		expect(frame).toHaveBeenCalledTimes(3);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS * 3.5);
		expect(frame).toHaveBeenCalledTimes(4);
		intervalMs = BACKGROUND_FRAME_INTERVAL_MS / 4;
		browser.focus(true);
		browser.advance(BACKGROUND_FRAME_INTERVAL_MS * 3.75);
		expect(frame).toHaveBeenCalledTimes(5);
		stop();
	});

	it("does not reschedule when the consumer stops during its frame", () => {
		const browser = browserFrames(true);
		const stop = startPresentationFrameLoop(
			() => stop(),
			() => 0,
		);
		browser.deliver(0);
		expect(browser.pending.size).toBe(0);
		expect(browser.tasks).toHaveLength(0);
	});

	it("yields before re-arming while keeping drawing in the browser frame callback", () => {
		const browser = browserFrames(true);
		const frame = vi.fn();
		const stop = startPresentationFrameLoop(frame, () => 0);
		browser.deliver(0);
		expect(frame).toHaveBeenCalledExactlyOnceWith(0);
		expect(browser.pending.size).toBe(0);
		browser.deliver(BACKGROUND_FRAME_INTERVAL_MS);
		expect(frame).toHaveBeenCalledTimes(1);
		browser.runTasks();
		expect(frame).toHaveBeenCalledTimes(1);
		browser.deliver(BACKGROUND_FRAME_INTERVAL_MS * 2);
		expect(frame).toHaveBeenLastCalledWith(BACKGROUND_FRAME_INTERVAL_MS * 2);
		stop();
		browser.runTasks();
	});

	it("does not resurrect a stopped loop when its re-arm task is dispatched", () => {
		const browser = browserFrames(true);
		const frame = vi.fn();
		const stop = startPresentationFrameLoop(frame, () => 0);
		browser.deliver(0);
		expect(browser.tasks).toHaveLength(1);
		stop();
		browser.runTasks();
		expect(browser.pending.size).toBe(0);
		browser.deliver(BACKGROUND_FRAME_INTERVAL_MS);
		expect(frame).toHaveBeenCalledTimes(1);
	});

	it("reports a deferred browser request failure", async () => {
		const browser = browserFrames(true);
		const stop = startPresentationFrameLoop(vi.fn(), () => 0);
		browser.deliver(0);
		const failure = new Error("Browser frame request failed.");
		browser.requestAnimationFrame.mockImplementationOnce(() => {
			throw failure;
		});
		browser.runTasks();
		await Promise.resolve();
		expect(browser.reportError).toHaveBeenCalledExactlyOnceWith(failure);
		stop();
	});

	it("reads live background cadence changes including unlimited without restarting", () => {
		const browser = browserFrames(false);
		const frame = vi.fn();
		let limitFps: number | null = 2;
		const loop = createPresentationFrameLoop(() => limitFps);
		const stop = loop(frame, () => 0);
		browser.advance(0);
		browser.advance(250);
		expect(frame).toHaveBeenCalledTimes(1);
		browser.advance(500);
		expect(frame).toHaveBeenCalledTimes(2);
		limitFps = null;
		browser.advance(516);
		expect(frame).toHaveBeenCalledTimes(3);
		browser.advance(532);
		expect(frame).toHaveBeenCalledTimes(4);
		stop();
	});

	it("hits the average target rate on non-divisor display refresh rates via phase accumulation", () => {
		const browser = browserFrames(false);
		const frame = vi.fn();
		const loop = createPresentationFrameLoop(() => 60);
		const stop = loop(frame, () => 0);
		const vblankMs = 1_000 / 144;
		// Advance across 144 vblanks (1 second) after the initial frame at t = 0.
		for (let tick = 0; tick <= 144; tick += 1) {
			browser.advance(tick * vblankMs);
		}
		// Initial frame + 60 frames over 1 second (instead of 48 from ceiling quantization).
		expect(frame).toHaveBeenCalledTimes(61);
		stop();
	});

	it("drives fallback ticks when requestAnimationFrame stalls on an occluded window and stops cleanly", () => {
		vi.useFakeTimers();
		try {
			const browser = browserFrames(false);
			const frame = vi.fn();
			const loop = createPresentationFrameLoop(() => 30);
			const stop = loop(frame, () => 0);

			// Compositor withholds rAF: fallback watchdog cancels the pending rAF and ticks once.
			expect(browser.pending.size).toBe(1);
			vi.advanceTimersByTime(OCCLUDED_FRAME_FALLBACK_INTERVAL_MS - 1);
			expect(frame).not.toHaveBeenCalled();

			vi.advanceTimersByTime(1);
			expect(frame).toHaveBeenCalledTimes(1);
			expect(browser.pending.size).toBe(0);

			// Re-arming queues the next rAF + watchdog; another occluded interval delivers a second frame.
			browser.runTasks();
			expect(browser.pending.size).toBe(1);
			vi.advanceTimersByTime(OCCLUDED_FRAME_FALLBACK_INTERVAL_MS);
			expect(frame).toHaveBeenCalledTimes(2);

			// Resuming normal rAF cancels the watchdog without double-firing.
			browser.runTasks();
			const resumeTime = performance.now() + 50;
			browser.deliver(resumeTime);
			expect(frame).toHaveBeenCalledTimes(3);
			vi.advanceTimersByTime(OCCLUDED_FRAME_FALLBACK_INTERVAL_MS * 2);
			expect(frame).toHaveBeenCalledTimes(3);

			// Stopping cancels any pending fallback watchdog.
			browser.runTasks();
			stop();
			vi.advanceTimersByTime(OCCLUDED_FRAME_FALLBACK_INTERVAL_MS * 3);
			expect(frame).toHaveBeenCalledTimes(3);
		} finally {
			vi.useRealTimers();
		}
	});

	it("respects a slower background frame cap during occluded fallback", () => {
		vi.useFakeTimers();
		try {
			browserFrames(false);
			const frame = vi.fn();
			const loop = createPresentationFrameLoop(() => 2); // 500ms > 250ms fallback floor
			const stop = loop(frame, () => 0);

			vi.advanceTimersByTime(OCCLUDED_FRAME_FALLBACK_INTERVAL_MS);
			expect(frame).not.toHaveBeenCalled();
			vi.advanceTimersByTime(500 - OCCLUDED_FRAME_FALLBACK_INTERVAL_MS);
			expect(frame).toHaveBeenCalledTimes(1);

			stop();
		} finally {
			vi.useRealTimers();
		}
	});

	it("does not read cadence getters synchronously on start (prevents Svelte $effect reactivity leaks)", () => {
		const browser = browserFrames(false);
		const readBackgroundLimit = vi.fn(() => 30);
		const readMinimumInterval = vi.fn(() => 0);
		const loop = createPresentationFrameLoop(readBackgroundLimit);
		const stop = loop(vi.fn(), readMinimumInterval);
		expect(readBackgroundLimit).not.toHaveBeenCalled();
		expect(readMinimumInterval).not.toHaveBeenCalled();
		browser.advance(0);
		expect(readBackgroundLimit).toHaveBeenCalledTimes(1);
		expect(readMinimumInterval).toHaveBeenCalledTimes(1);
		stop();
	});
});
