<script module lang="ts">
	/** Shared 250 ms wall-clock ticker so N countdown rows share one interval instead of N timers. */
	const subscribers = new Set<(nowMs: number) => void>();
	let sharedTimer: number | null = null;

	function subscribeCountdownClock(cb: (nowMs: number) => void): () => void {
		subscribers.add(cb);
		if (sharedTimer === null) {
			sharedTimer = window.setInterval(() => {
				const now = Date.now();
				for (const listener of subscribers) listener(now);
			}, 250);
		}
		return () => {
			subscribers.delete(cb);
			if (subscribers.size === 0 && sharedTimer !== null) {
				window.clearInterval(sharedTimer);
				sharedTimer = null;
			}
		};
	}
</script>

<script lang="ts">
	import type { PluginTone } from "../../app/plugins/plugin-ui-contract";
	import { formatDuration } from "../../app/ui/duration-format";

	interface Props {
		readonly endsAtMs: number;
		readonly durationMs?: number;
		readonly label?: string;
		readonly expiredText?: string;
		readonly tone?: PluginTone;
		readonly compact?: boolean;
		/** Pause wall-clock subscription while inside a hidden retained HUD window. */
		readonly active?: boolean;
	}

	const {
		endsAtMs,
		durationMs,
		label,
		expiredText = "Ready",
		tone = "default",
		compact = false,
		active = true,
	}: Props = $props();

	let nowMs = $state(Date.now());

	$effect(() => {
		if (!active) return;
		const now = Date.now();
		nowMs = now;
		if (endsAtMs <= now) return;
		const unsub = subscribeCountdownClock((tickNow) => {
			nowMs = tickNow;
			if (tickNow >= endsAtMs) unsub();
		});
		return unsub;
	});

	const remainingMs = $derived(Math.max(0, endsAtMs - nowMs));
	const fraction = $derived(
		durationMs !== undefined && durationMs > 0
			? Math.max(0, Math.min(1, remainingMs / durationMs))
			: null,
	);

	function formatRemaining(ms: number): string {
		if (ms <= 0) return expiredText;
		if (ms < 10_000) return `${(ms / 1000).toFixed(1)}s`;
		const totalSeconds = Math.ceil(ms / 1000);
		if (totalSeconds >= 86_400) {
			const days = Math.floor(totalSeconds / 86_400);
			const remHours = Math.floor((totalSeconds % 86_400) / 3_600);
			return `${days}d ${remHours}h`;
		}
		return formatDuration(totalSeconds);
	}
</script>

<div
	class="plugin-countdown"
	class:plugin-countdown-compact={compact}
	data-tone={tone}
>
	{#if label !== undefined && !compact}
		<div class="plugin-countdown-header">
			<span class="plugin-countdown-label">{label}</span>
			<span class="plugin-countdown-time">{formatRemaining(remainingMs)}</span>
		</div>
	{:else}
		<span class="plugin-countdown-time">{formatRemaining(remainingMs)}</span>
	{/if}
	{#if fraction !== null && !compact}
		<div class="plugin-countdown-track">
			<div
				class="plugin-countdown-fill"
				style:width={`${(fraction * 100).toFixed(1)}%`}
			></div>
		</div>
	{/if}
</div>

<style>
	@layer components {
		.plugin-countdown {
			display: flex;
			flex-direction: column;
			gap: 3px;
			min-width: 0;
			flex: 1 1 auto;
		}
		.plugin-countdown-compact {
			display: inline-flex;
			flex: 0 0 auto;
		}
		.plugin-countdown-header {
			display: flex;
			justify-content: space-between;
			align-items: baseline;
			gap: 8px;
		}
		.plugin-countdown-label {
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.plugin-countdown-time {
			font-variant-numeric: tabular-nums;
			white-space: nowrap;
			color: var(--ui-color-text);
		}
		.plugin-countdown[data-tone="accent"] .plugin-countdown-time {
			color: var(--ui-color-accent);
		}
		.plugin-countdown[data-tone="info"] .plugin-countdown-time {
			color: var(--ui-color-info);
		}
		.plugin-countdown[data-tone="warn"] .plugin-countdown-time {
			color: var(--ui-color-warning);
		}
		.plugin-countdown[data-tone="error"] .plugin-countdown-time {
			color: var(--ui-color-danger);
		}
		.plugin-countdown[data-tone="success"] .plugin-countdown-time {
			color: var(--ui-color-success);
		}
		.plugin-countdown[data-tone="muted"] .plugin-countdown-time {
			color: var(--ui-color-muted);
		}
		.plugin-countdown-track {
			height: 6px;
			border-radius: 3px;
			background: color-mix(in srgb, var(--ui-color-border) 45%, transparent);
			overflow: hidden;
		}
		.plugin-countdown-fill {
			height: 100%;
			background: var(--ui-color-accent);
			transition: width 200ms linear;
		}
		.plugin-countdown[data-tone="info"] .plugin-countdown-fill {
			background: var(--ui-color-info);
		}
		.plugin-countdown[data-tone="warn"] .plugin-countdown-fill {
			background: var(--ui-color-warning);
		}
		.plugin-countdown[data-tone="error"] .plugin-countdown-fill {
			background: var(--ui-color-danger);
		}
		.plugin-countdown[data-tone="success"] .plugin-countdown-fill {
			background: var(--ui-color-success);
		}
	}
</style>
