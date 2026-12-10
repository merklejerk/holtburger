import { CLIENT_TUNING } from "../settings/tuning";

/** Minimal scroll-container surface needed to track bottom-following intent. */
export interface ChatScrollElement {
	readonly clientHeight: number;
	readonly scrollHeight: number;
	scrollTop: number;
	readonly style: { overflowAnchor: string };
}

/**
 * Imperative bottom-follow state machine for the chat history viewport.
 *
 * Inactive history always pins to the newest line. Active history preserves a
 * scrolled-up reading position with native scroll anchoring, while continuing
 * to follow across multi-message bursts, FIFO evictions, and layout resizes
 * whenever the reader is at the bottom.
 */
export class ChatBufferFollow {
	readonly #bottomTolerance: number;
	#element: ChatScrollElement | null = null;
	#interactive = false;
	#following = true;
	#lastScrollTop = 0;

	constructor(bottomTolerance = CLIENT_TUNING.chat.bottomToleranceCssPixels) {
		this.#bottomTolerance = bottomTolerance;
	}

	/** Current bottom-following intent, exposed for inspection and tests. */
	get following(): boolean {
		return this.#following;
	}

	/** Bind the mounted scroll container and align initial position and anchoring. */
	attach(element: ChatScrollElement): void {
		this.#element = element;
		this.#scrollToBottom(element);
	}

	/** Release the scroll container and reset lifetime state on unmount. */
	detach(): void {
		if (this.#element !== null) this.#element.style.overflowAnchor = "";
		this.#element = null;
		this.#interactive = false;
		this.#following = true;
		this.#lastScrollTop = 0;
	}

	/** Ending history interaction immediately returns the viewport to live messages. */
	setInteractive(interactive: boolean): void {
		this.#interactive = interactive;
		if (!interactive && this.#element !== null)
			this.#scrollToBottom(this.#element);
	}

	/**
	 * Capture any user scroll or fit-to-viewport resize that happened before its
	 * queued event fired, immediately before content changes mutate the DOM.
	 */
	captureScrollIntent(): void {
		const element = this.#element;
		if (element === null || !this.#interactive) return;
		if (element.scrollTop !== this.#lastScrollTop) {
			this.#lastScrollTop = element.scrollTop;
			this.#setFollowing(element, this.#atBottom(element));
		} else if (!this.#following && this.#atBottom(element)) {
			this.#setFollowing(element, true);
		}
	}

	/**
	 * Reconcile scroll position after DOM content commits or container/content
	 * resizes, pinning synchronously when following or when all lines now fit.
	 */
	syncLayout(): void {
		const element = this.#element;
		if (element === null) return;
		if (!this.#interactive || this.#following || this.#atBottom(element)) {
			this.#scrollToBottom(element);
			return;
		}
		// Keep lastScrollTop aligned if DOM shrinking or scroll anchoring adjusted it.
		this.#lastScrollTop = element.scrollTop;
	}

	/** Handle browser `scroll` notifications from user input or layout clamping. */
	handleScroll(): void {
		const element = this.#element;
		if (element === null) return;
		if (!this.#interactive) {
			this.#scrollToBottom(element);
			return;
		}
		// Ignore our own scroll notifications, which can arrive after a later layout update.
		if (element.scrollTop === this.#lastScrollTop) return;
		this.#lastScrollTop = element.scrollTop;
		this.#setFollowing(element, this.#atBottom(element));
	}

	#atBottom(element: ChatScrollElement): boolean {
		return (
			element.scrollHeight - element.clientHeight - element.scrollTop <=
			this.#bottomTolerance
		);
	}

	#setFollowing(element: ChatScrollElement, next: boolean): void {
		this.#following = next;
		// Disable scroll anchoring while pinned to the bottom so FIFO eviction and
		// wrapping resizes cannot anchor to an older visible line and pull off bottom.
		element.style.overflowAnchor = next ? "none" : "auto";
	}

	#scrollToBottom(element: ChatScrollElement): void {
		this.#setFollowing(element, true);
		element.scrollTop = element.scrollHeight;
		this.#lastScrollTop = element.scrollTop;
	}
}
