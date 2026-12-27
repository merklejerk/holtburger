<script lang="ts">
	import { onDestroy } from "svelte";
	import {
		UI_SCALE_CHANGE_EVENT,
		pointerUiScale,
		trackUiPointerGesture,
	} from "../../app/theme/ui-scale";
	import type { ClientApiStatusPanel } from "../session/host-contract";
	import {
		parseApiStatusMarkdown,
		type ApiStatusTextRun,
	} from "./api-status-markdown";

	const MIN_THUMB_HEIGHT_PX = 24;
	const TRACK_VERTICAL_INSET_PX = 4;

	interface Props {
		readonly status: ClientApiStatusPanel;
	}

	const { status }: Props = $props();
	const blocks = $derived(parseApiStatusMarkdown(status.content));

	let bodyElement = $state<HTMLDivElement | null>(null);
	let contentElement = $state<HTMLDivElement | null>(null);
	let scrollTop = $state(0);
	let scrollHeight = $state(0);
	let clientHeight = $state(0);
	let dragging = $state(false);
	let stopDrag: (() => void) | null = null;

	const maxScroll = $derived(Math.max(0, scrollHeight - clientHeight));
	const overflows = $derived(maxScroll > 1);
	const trackHeight = $derived(
		Math.max(0, clientHeight - TRACK_VERTICAL_INSET_PX),
	);
	const thumbHeight = $derived(
		overflows && scrollHeight > 0 && trackHeight > 0
			? Math.min(
					trackHeight,
					Math.max(
						MIN_THUMB_HEIGHT_PX,
						(clientHeight / scrollHeight) * trackHeight,
					),
				)
			: 0,
	);
	const maxThumbTravel = $derived(Math.max(0, trackHeight - thumbHeight));
	const thumbTop = $derived(
		overflows && maxScroll > 0
			? (Math.min(scrollTop, maxScroll) / maxScroll) * maxThumbTravel
			: 0,
	);

	function syncMetrics(): void {
		if (bodyElement === null) return;
		scrollHeight = bodyElement.scrollHeight;
		clientHeight = bodyElement.clientHeight;
		const limit = Math.max(0, scrollHeight - clientHeight);
		if (bodyElement.scrollTop > limit) {
			bodyElement.scrollTop = limit;
		}
		scrollTop = bodyElement.scrollTop;
	}

	function setScrollTop(next: number): void {
		if (bodyElement === null) return;
		const clamped = Math.max(0, Math.min(maxScroll, next));
		bodyElement.scrollTop = clamped;
		scrollTop = bodyElement.scrollTop;
	}

	function endDrag(): void {
		stopDrag?.();
		stopDrag = null;
		dragging = false;
	}

	function startThumbDrag(event: PointerEvent, initialScrollTop: number): void {
		if (event.button !== 0 || maxScroll <= 0 || maxThumbTravel <= 0) return;
		event.preventDefault();
		event.stopPropagation();
		const scale = pointerUiScale(event);
		const startY = event.clientY;
		const scrollPerUnit = maxScroll / maxThumbTravel;
		endDrag();
		dragging = true;
		const cancelGesture = trackUiPointerGesture(
			window,
			event.pointerId,
			(moved) => {
				const deltaY = (moved.clientY - startY) / scale;
				setScrollTop(initialScrollTop + deltaY * scrollPerUnit);
			},
		);
		const finish = (ended: PointerEvent) => {
			if (ended.pointerId !== event.pointerId) return;
			endDrag();
		};
		window.addEventListener(UI_SCALE_CHANGE_EVENT, endDrag);
		window.addEventListener("pointerup", finish);
		window.addEventListener("pointercancel", finish);
		stopDrag = () => {
			cancelGesture();
			window.removeEventListener(UI_SCALE_CHANGE_EVENT, endDrag);
			window.removeEventListener("pointerup", finish);
			window.removeEventListener("pointercancel", finish);
		};
	}

	function handleTrackPointerDown(event: PointerEvent): void {
		if (event.button !== 0 || maxScroll <= 0 || maxThumbTravel <= 0) return;
		const track = event.currentTarget;
		if (!(track instanceof HTMLElement)) return;
		const rect = track.getBoundingClientRect();
		const scale = pointerUiScale(event);
		const localY = (event.clientY - rect.top) / scale;
		if (localY >= thumbTop && localY <= thumbTop + thumbHeight) {
			startThumbDrag(event, scrollTop);
			return;
		}
		const targetThumbTop = Math.max(
			0,
			Math.min(maxThumbTravel, localY - thumbHeight / 2),
		);
		const nextScrollTop = (targetThumbTop / maxThumbTravel) * maxScroll;
		setScrollTop(nextScrollTop);
		startThumbDrag(event, nextScrollTop);
	}

	function handleRailWheel(event: WheelEvent): void {
		if (!overflows) return;
		event.preventDefault();
		event.stopPropagation();
		setScrollTop(scrollTop + event.deltaY);
	}

	$effect(() => {
		const body = bodyElement;
		const content = contentElement;
		if (body === null || content === null) return;
		let frameHandle: number | null = null;
		const scheduleSync = () => {
			if (frameHandle !== null) return;
			frameHandle = window.requestAnimationFrame(() => {
				frameHandle = null;
				syncMetrics();
			});
		};
		syncMetrics();
		const observer = new ResizeObserver(scheduleSync);
		observer.observe(body);
		observer.observe(content);
		return () => {
			observer.disconnect();
			if (frameHandle !== null) {
				window.cancelAnimationFrame(frameHandle);
			}
		};
	});

	$effect(() => {
		// Re-measure whenever parsed markdown content changes.
		void blocks;
		syncMetrics();
	});

	onDestroy(endDrag);
</script>

{#snippet inlineRuns(runs: readonly ApiStatusTextRun[])}
	{#each runs as run, index (index)}
		<span
			class:api-status-bold={run.bold}
			class:api-status-italic={run.italic}
			class:api-status-underline={run.underline}
			class:api-status-strike={run.strikethrough}>{run.text}</span
		>
	{/each}
{/snippet}

<section
	class="api-status-panel ui-hud-overlay-scrim"
	role="status"
	aria-live="polite"
	aria-label={status.title ?? "API status"}
>
	{#if status.title !== null}
		<header class="api-status-header ui-readout">
			<span class="api-status-title">{status.title}</span>
		</header>
	{/if}
	<div class="api-status-body-wrap">
		<div
			id="api-status-scroll-region"
			bind:this={bodyElement}
			class="api-status-body"
		>
			<div bind:this={contentElement} class="api-status-content">
				{#each blocks as block, blockIndex (blockIndex)}
					{#if block.kind === "paragraph"}
						<p class="api-status-paragraph">
							{#each block.lines as line, lineIndex (lineIndex)}
								{#if lineIndex > 0}<br />{/if}{@render inlineRuns(line)}
							{/each}
						</p>
					{:else if block.kind === "bullet-list"}
						<ul class="api-status-list api-status-bullets">
							{#each block.items as item, itemIndex (itemIndex)}
								{#if item.checked !== null}
									<li class="api-status-task-item">
										<span
											class="api-status-checkbox"
											class:api-status-checkbox-checked={item.checked}
											aria-hidden="true"
										>
											{#if item.checked}
												<svg viewBox="0 0 12 12">
													<path
														d="M2.2 6.2 4.8 8.8 9.8 3.4"
														fill="none"
														stroke="currentColor"
														stroke-width="1.8"
														stroke-linecap="round"
														stroke-linejoin="round"
													/>
												</svg>
											{/if}
										</span>
										<span class="api-status-task-label"
											>{@render inlineRuns(item.runs)}</span
										>
									</li>
								{:else}
									<li>{@render inlineRuns(item.runs)}</li>
								{/if}
							{/each}
						</ul>
					{:else}
						<ol class="api-status-list api-status-ordered" start={block.start}>
							{#each block.items as item, itemIndex (itemIndex)}
								<li>{@render inlineRuns(item)}</li>
							{/each}
						</ol>
					{/if}
				{/each}
			</div>
		</div>
		{#if overflows}
			<div
				class="api-status-scrollbar"
				class:api-status-scrollbar-dragging={dragging}
				role="scrollbar"
				aria-label="Scroll status content"
				aria-controls="api-status-scroll-region"
				aria-orientation="vertical"
				aria-valuemin={0}
				aria-valuemax={Math.round(maxScroll)}
				aria-valuenow={Math.round(scrollTop)}
				tabindex="-1"
				onpointerdown={handleTrackPointerDown}
				onwheel={handleRailWheel}
			>
				<div
					class="api-status-scrollbar-thumb"
					style:height={`${thumbHeight}px`}
					style:transform={`translateY(${thumbTop}px)`}
				></div>
			</div>
		{/if}
	</div>
</section>

<style>
	@layer components {
		.api-status-panel {
			display: flex;
			flex-direction: column;
			width: 100%;
			height: 100%;
			min-height: 0;
			overflow: hidden;
			color: var(--ui-color-text);
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			line-height: 1.4;
			pointer-events: none;
		}
		.api-status-header {
			flex: 0 0 auto;
			padding: 4px 16px;
		}
		.api-status-title {
			display: block;
			color: var(--ui-color-accent);
			font-family: var(--ui-font-heading);
			font-weight: 700;
			letter-spacing: 0.02em;
			white-space: nowrap;
			overflow: hidden;
			text-overflow: ellipsis;
		}
		.api-status-body-wrap {
			position: relative;
			flex: 1 1 auto;
			min-height: 0;
			display: flex;
			pointer-events: none;
		}
		.api-status-body {
			flex: 1 1 auto;
			min-height: 0;
			overflow-y: auto;
			padding: 8px 16px 8px 10px;
			scrollbar-width: none;
			pointer-events: none;
			text-shadow: 0 1px 2px var(--ui-color-shadow);
		}
		.api-status-body::-webkit-scrollbar {
			display: none;
		}
		.api-status-content {
			display: flex;
			flex-direction: column;
			gap: 6px;
			overflow-wrap: anywhere;
		}
		.api-status-scrollbar {
			position: absolute;
			top: 2px;
			right: 2px;
			bottom: 2px;
			width: 10px;
			padding: 0 2px;
			box-sizing: border-box;
			pointer-events: auto;
			cursor: pointer;
			touch-action: none;
		}
		.api-status-scrollbar-thumb {
			width: 100%;
			border-radius: 3px;
			background-color: var(--ui-color-border, rgba(255, 255, 255, 0.3));
			opacity: 0.7;
			transition:
				background-color 140ms ease-out,
				opacity 140ms ease-out;
		}
		.api-status-scrollbar:hover .api-status-scrollbar-thumb,
		.api-status-scrollbar-dragging .api-status-scrollbar-thumb {
			background-color: var(--ui-color-accent);
			opacity: 1;
		}
		.api-status-paragraph {
			margin: 0;
		}
		.api-status-list {
			margin: 0;
			padding-left: 1.25em;
			display: flex;
			flex-direction: column;
			gap: 3px;
		}
		.api-status-bullets {
			list-style-type: disc;
		}
		.api-status-task-item {
			list-style-type: none;
			margin-left: -1.25em;
			display: flex;
			align-items: flex-start;
			gap: 6px;
		}
		.api-status-checkbox {
			flex: 0 0 auto;
			width: 1em;
			height: 1em;
			margin-top: calc((1lh - 1em) / 2);
			border-radius: 3px;
			border: 1px solid var(--ui-color-border, rgba(255, 255, 255, 0.35));
			display: inline-flex;
			align-items: center;
			justify-content: center;
			color: var(--ui-color-accent);
			box-sizing: border-box;
		}
		.api-status-checkbox-checked {
			border-color: var(--ui-color-accent);
			background: color-mix(in srgb, var(--ui-color-accent) 18%, transparent);
		}
		.api-status-checkbox svg {
			width: 0.77em;
			height: 0.77em;
			display: block;
		}
		.api-status-task-label {
			flex: 1 1 auto;
			min-width: 0;
		}
		.api-status-ordered {
			list-style-type: decimal;
		}
		.api-status-bold {
			font-weight: 700;
		}
		.api-status-italic {
			font-style: italic;
		}
		.api-status-underline {
			text-decoration: underline;
			text-underline-offset: 2px;
		}
		.api-status-strike {
			text-decoration: line-through;
		}
		.api-status-underline.api-status-strike {
			text-decoration: underline line-through;
			text-underline-offset: 2px;
		}
	}
</style>
