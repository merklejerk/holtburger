import { describe, expect, it } from "vitest";

import { CLIENT_TUNING } from "../settings/tuning";
import { ChatBufferFollow, type ChatScrollElement } from "./chat-buffer-follow";

/**
 * Minimal browser-like scroll viewport simulating scroll clamping, queued
 * `scroll` notifications, ResizeObserver delivery, and Chromium scroll anchoring.
 */
class FakeChatScrollElement implements ChatScrollElement {
	clientHeight: number;
	scrollHeight: number;
	readonly style = { overflowAnchor: "" };
	#scrollTop = 0;
	#scrollQueued = false;
	#resizeQueued = false;

	constructor(clientHeight: number, scrollHeight: number) {
		this.clientHeight = clientHeight;
		this.scrollHeight = scrollHeight;
	}

	get maxScrollTop(): number {
		return Math.max(0, this.scrollHeight - this.clientHeight);
	}

	get scrollTop(): number {
		return this.#scrollTop;
	}

	set scrollTop(value: number) {
		const clamped = Math.max(0, Math.min(value, this.maxScrollTop));
		if (clamped !== this.#scrollTop) {
			this.#scrollTop = clamped;
			this.#scrollQueued = true;
		}
	}

	/** Simulate appending lines at the bottom without evicting top lines. */
	appendHeight(delta: number): void {
		if (delta !== 0) {
			this.scrollHeight += delta;
			this.#resizeQueued = true;
		}
	}

	/**
	 * Simulate FIFO retention eviction: removes `evictedHeight` from the top
	 * and appends `addedHeight` at the bottom. Mirrors Chromium's scroll
	 * anchoring when `overflowAnchor !== "none"` and `scrollTop > 0`.
	 */
	evictAndAppend(evictedHeight: number, addedHeight: number): void {
		const previousHeight = this.scrollHeight;
		this.scrollHeight = Math.max(
			0,
			this.scrollHeight - evictedHeight + addedHeight,
		);
		if (this.scrollHeight !== previousHeight) this.#resizeQueued = true;
		if (this.style.overflowAnchor !== "none" && this.#scrollTop > 0) {
			this.scrollTop = this.#scrollTop - evictedHeight;
		} else {
			this.scrollTop = this.#scrollTop;
		}
	}

	/** Simulate resizing the container or re-wrapping content above the viewport. */
	resize(
		nextClientHeight: number,
		nextScrollHeight: number,
		aboveViewportShift = 0,
	): void {
		if (
			nextClientHeight !== this.clientHeight ||
			nextScrollHeight !== this.scrollHeight
		) {
			this.#resizeQueued = true;
		}
		this.clientHeight = nextClientHeight;
		this.scrollHeight = nextScrollHeight;
		if (
			aboveViewportShift !== 0 &&
			this.style.overflowAnchor !== "none" &&
			this.#scrollTop > 0
		) {
			this.scrollTop = this.#scrollTop + aboveViewportShift;
		} else {
			this.scrollTop = this.#scrollTop;
		}
	}

	/** Deliver queued scroll before ResizeObserver, matching Chromium's frame order. */
	flushFrame(follow: ChatBufferFollow): void {
		if (this.#scrollQueued) {
			this.#scrollQueued = false;
			follow.handleScroll();
		}
		if (this.#resizeQueued) {
			this.#resizeQueued = false;
			follow.syncLayout();
		}
	}
}

describe("chat buffer bottom-following", () => {
	const tolerance = CLIENT_TUNING.chat.bottomToleranceCssPixels;

	it("keeps following across multiple messages arriving in the same frame while active", () => {
		const element = new FakeChatScrollElement(200, 1_200);
		const follow = new ChatBufferFollow();
		follow.attach(element);
		follow.setInteractive(true);
		expect(element.scrollTop).toBe(1_000);
		expect(element.style.overflowAnchor).toBe("none");

		// Message A arrives while chat history is interactive, before any frame flushes.
		follow.captureScrollIntent();
		element.appendHeight(24);
		follow.syncLayout();
		expect(element.scrollTop).toBe(1_024);

		// Message B arrives in the same frame, followed by a filtered-out message (0 height delta).
		follow.captureScrollIntent();
		element.appendHeight(24);
		follow.syncLayout();

		follow.captureScrollIntent();
		element.appendHeight(0);
		follow.syncLayout();

		element.flushFrame(follow);
		expect(follow.following).toBe(true);
		expect(element.scrollTop).toBe(1_048);
	});

	it("stays pinned to the bottom on FIFO eviction at retention cap when heights match or differ", () => {
		const element = new FakeChatScrollElement(200, 5_000);
		const follow = new ChatBufferFollow();
		follow.attach(element);
		follow.setInteractive(true);

		// Same-height swap: total scrollHeight is unchanged, so ResizeObserver never fires.
		follow.captureScrollIntent();
		element.evictAndAppend(20, 20);
		follow.syncLayout();
		element.flushFrame(follow);
		expect(follow.following).toBe(true);
		expect(element.scrollTop).toBe(4_800);

		// Different-height swap: scrollHeight grows and ResizeObserver fires after scroll.
		follow.captureScrollIntent();
		element.evictAndAppend(20, 40);
		follow.syncLayout();
		element.flushFrame(follow);
		expect(follow.following).toBe(true);
		expect(element.scrollTop).toBe(4_820);
	});

	it("stays pinned across panel shrink and wrapping resizes while active", () => {
		const element = new FakeChatScrollElement(200, 1_200);
		const follow = new ChatBufferFollow();
		follow.attach(element);
		follow.setInteractive(true);

		// Panel narrows and wraps lines above and below viewport; overflow-anchor: none prevents false unfollow.
		element.resize(160, 1_260, 20);
		// A message arrives even before ResizeObserver has fired for the resize.
		follow.captureScrollIntent();
		element.appendHeight(20);
		follow.syncLayout();
		element.flushFrame(follow);

		expect(follow.following).toBe(true);
		expect(element.scrollTop).toBe(element.maxScrollTop);
	});

	it("preserves a scrolled-up reading position and native scroll anchoring while active", () => {
		const element = new FakeChatScrollElement(200, 5_000);
		const follow = new ChatBufferFollow();
		follow.attach(element);
		follow.setInteractive(true);

		// User scrolls up well past the bottom tolerance.
		element.scrollTop = 2_000;
		element.flushFrame(follow);
		expect(follow.following).toBe(false);
		expect(element.style.overflowAnchor).toBe("auto");

		// FIFO eviction shifts scrollTop upward via native scroll anchoring and must not snap to bottom.
		follow.captureScrollIntent();
		element.evictAndAppend(20, 20);
		follow.syncLayout();
		element.flushFrame(follow);
		expect(follow.following).toBe(false);
		expect(element.scrollTop).toBe(1_980);

		// Appending another line keeps the reader undisturbed.
		follow.captureScrollIntent();
		element.appendHeight(40);
		follow.syncLayout();
		element.flushFrame(follow);
		expect(follow.following).toBe(false);
		expect(element.scrollTop).toBe(1_980);
	});

	it("honors user scrolls that happen before their queued scroll event dispatches", () => {
		const element = new FakeChatScrollElement(200, 1_200);
		const follow = new ChatBufferFollow();
		follow.attach(element);
		follow.setInteractive(true);

		// User drags up beyond tolerance, then a message arrives before the queued scroll event.
		element.scrollTop = element.maxScrollTop - (tolerance + 10);
		follow.captureScrollIntent();
		element.appendHeight(24);
		follow.syncLayout();
		element.flushFrame(follow);
		expect(follow.following).toBe(false);
		expect(element.scrollTop).toBe(1_000 - (tolerance + 10));

		// User scrolls back within bottom tolerance, then a message arrives before the queued scroll event.
		element.scrollTop = element.maxScrollTop - tolerance;
		follow.captureScrollIntent();
		element.appendHeight(24);
		follow.syncLayout();
		element.flushFrame(follow);
		expect(follow.following).toBe(true);
		expect(element.scrollTop).toBe(element.maxScrollTop);
	});

	it("resumes following when content fits without scrolling, before a resize settles, or when inactive", () => {
		const element = new FakeChatScrollElement(200, 1_200);
		const follow = new ChatBufferFollow();
		follow.attach(element);
		follow.setInteractive(true);

		// Scroll to top so filtering down to fit leaves scrollTop at 0 with no scroll event.
		element.scrollTop = 0;
		element.flushFrame(follow);
		expect(follow.following).toBe(false);

		follow.captureScrollIntent();
		element.scrollHeight = 120;
		follow.syncLayout();
		expect(follow.following).toBe(true);
		expect(element.style.overflowAnchor).toBe("none");

		// Grow content, scroll to top, then grow the viewport so everything fits before ResizeObserver runs.
		follow.captureScrollIntent();
		element.appendHeight(180);
		follow.syncLayout();
		element.scrollTop = 0;
		element.flushFrame(follow);
		expect(follow.following).toBe(false);

		element.resize(300, 300);
		follow.captureScrollIntent();
		element.appendHeight(60);
		follow.syncLayout();
		element.flushFrame(follow);
		expect(follow.following).toBe(true);
		expect(element.scrollTop).toBe(element.maxScrollTop);

		// Ending history interaction immediately snaps back, and inactive scrolls always re-pin.
		element.scrollTop = 0;
		element.flushFrame(follow);
		expect(follow.following).toBe(false);

		follow.setInteractive(false);
		expect(follow.following).toBe(true);
		expect(element.scrollTop).toBe(element.maxScrollTop);

		element.scrollTop = 0;
		element.flushFrame(follow);
		expect(element.scrollTop).toBe(element.maxScrollTop);

		follow.detach();
		expect(element.style.overflowAnchor).toBe("");
	});
});
