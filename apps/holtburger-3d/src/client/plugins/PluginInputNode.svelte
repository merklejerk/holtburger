<script lang="ts">
	import { onDestroy } from "svelte";
	import "./plugin-ui.css";

	interface Props {
		readonly label?: string;
		readonly value: string;
		readonly placeholder?: string;
		readonly inputKind?: "text" | "number";
		readonly disabled?: boolean;
		readonly onChange?: string;
		readonly onSubmit?: string;
		readonly onAction: (action: string, payload?: unknown) => void;
	}

	const {
		label,
		value,
		placeholder,
		inputKind = "text",
		disabled = false,
		onChange,
		onSubmit,
		onAction,
	}: Props = $props();

	let localDraft = $state<string | null>(null);
	let debounceTimer: number | null = null;
	let pendingDispatchedValue: string | null = null;

	function cancelPendingDebounce(): void {
		if (debounceTimer !== null) {
			window.clearTimeout(debounceTimer);
			debounceTimer = null;
		}
	}

	function handleInputChange(nextValue: string): void {
		localDraft = nextValue;
		if (onChange === undefined) return;
		cancelPendingDebounce();
		debounceTimer = window.setTimeout(() => {
			debounceTimer = null;
			pendingDispatchedValue = nextValue;
			onAction(onChange, nextValue);
		}, 150);
	}

	$effect(() => {
		// Reconcile authoritative value once no local typing burst is still debouncing.
		const nextAuthoritative = value;
		if (debounceTimer !== null) return;
		if (
			pendingDispatchedValue !== null &&
			nextAuthoritative === pendingDispatchedValue
		) {
			pendingDispatchedValue = null;
		}
		localDraft = null;
	});

	onDestroy(cancelPendingDebounce);
</script>

<label class="plugin-field">
	{#if label !== undefined}
		<span class="plugin-field-label">{label}</span>
	{/if}
	<input
		class="ui-input plugin-input"
		type={inputKind}
		value={localDraft ?? value}
		{placeholder}
		{disabled}
		oninput={(e) => handleInputChange(e.currentTarget.value)}
		onkeydown={(e) => {
			if (e.key === "Enter" && onSubmit !== undefined) {
				e.preventDefault();
				cancelPendingDebounce();
				pendingDispatchedValue = null;
				onAction(onSubmit, e.currentTarget.value);
			}
		}}
	/>
</label>

<style>
	@layer components {
		.plugin-input {
			min-width: 0;
		}
	}
</style>
