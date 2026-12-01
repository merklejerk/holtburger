<script lang="ts">
	import { onMount } from "svelte";
	import { formatError } from "../../lib/format-error";
	import {
		type WindowDisplayRequest,
		type WindowDisplaySnapshot,
	} from "../desktop/window-display-contract";
	import {
		observeWindowDisplay,
		windowDisplayBridge,
	} from "../desktop/window-display-transport";
	import "./settings-controls.css";

	const bridge = windowDisplayBridge();
	let snapshot = $state<WindowDisplaySnapshot | null>(null);
	let pending = $state(false);
	let error = $state<string | null>(null);
	let disabled = $derived(
		pending ||
			snapshot === null ||
			snapshot.busy ||
			snapshot.confirmation !== null,
	);
	let selectedSize = $derived.by(() => {
		const current = snapshot;
		if (current === null) return "custom";
		return current.presets
			.findIndex(
				(size) =>
					size.width === current.contentSize.width &&
					size.height === current.contentSize.height,
			)
			.toString();
	});

	onMount(() => {
		if (bridge === undefined) return;
		return observeWindowDisplay(
			bridge,
			(value) => {
				snapshot = value;
			},
			(failure) => {
				error = formatError(failure);
			},
		);
	});
	async function change(request: WindowDisplayRequest): Promise<void> {
		if (bridge === undefined || disabled) return;
		pending = true;
		error = null;
		try {
			await bridge.change(request);
		} catch (failure) {
			error = formatError(failure);
		} finally {
			pending = false;
		}
	}
	function chooseSize(value: string): void {
		const size = snapshot?.presets[Number(value)];
		if (size === undefined) return;
		void change({ kind: "size", size });
	}
</script>

{#if bridge !== undefined}
	<details class="ui-disclosure ui-disclosure-section" open>
		<summary>Display</summary>
		<div class="settings-section ui-disclosure-body">
			{#if snapshot !== null}
				<label class="ui-checkbox"
					><input
						type="checkbox"
						checked={snapshot.fullscreen}
						{disabled}
						onchange={(event) =>
							void change({
								kind: "fullscreen",
								enabled: event.currentTarget.checked,
							})}
					/> Fullscreen (F11)</label
				>
				<label class="ui-checkbox"
					><input
						type="checkbox"
						checked={snapshot.borderless}
						disabled={disabled || snapshot.fullscreen}
						onchange={(event) =>
							void change({
								kind: "borderless",
								enabled: event.currentTarget.checked,
							})}
					/> Borderless window (hide title bar)</label
				>
				<label class="ui-checkbox"
					><input
						type="checkbox"
						checked={snapshot.freeResize}
						disabled={disabled || snapshot.fullscreen}
						onchange={(event) =>
							void change({
								kind: "free-resize",
								enabled: event.currentTarget.checked,
							})}
					/> Free resize</label
				>
				<label
					>Window size
					<select
						value={selectedSize}
						disabled={disabled || snapshot.fullscreen}
						onchange={(event) => chooseSize(event.currentTarget.value)}
					>
						{#if selectedSize === "-1"}<option value="-1"
								>Custom — {snapshot.contentSize.width} × {snapshot.contentSize
									.height}</option
							>{/if}
						{#each snapshot.presets as size, index}<option
								value={index.toString()}>{size.width} × {size.height}</option
							>{/each}
					</select>
				</label>
			{:else}<p>Loading display settings…</p>{/if}
			{#if error !== null}<p role="alert">{error}</p>{/if}
		</div>
	</details>
{/if}
