<script lang="ts">
	import { onMount, untrack } from "svelte";
	import UiDialog from "../../app/ui/UiDialog.svelte";
	import type { PartyPreferences, QueuedPartyInvite } from "./party-state";
	interface Props {
		/** Retained character preferences seed this draft once, without live checkbox replacement. */
		readonly preferences: PartyPreferences;
		/** Suggested name is captured once for this editable draft. */
		readonly initialName: string;
		/** Optional recipient queued to receive an invitation once party creation settles. */
		readonly queuedInvite?: QueuedPartyInvite | null;
		/** Submit the name and settings together to the session owner. */
		readonly onSubmit: (
			name: string,
			settings: Pick<PartyPreferences, "shareXp" | "shareLoot">,
		) => void;
		/** Cancel the local draft without changing character preferences. */
		readonly onCancel: () => void;
	}
	const {
		preferences,
		initialName,
		queuedInvite = null,
		onSubmit,
		onCancel,
	}: Props = $props();
	let name = $state(untrack(() => initialName));
	let shareXp = $state(untrack(() => preferences.shareXp));
	let shareLoot = $state(untrack(() => preferences.shareLoot));
	let nameInput: HTMLInputElement;
	onMount(() => {
		nameInput.focus();
		nameInput.select();
	});
</script>

<UiDialog
	title="Create Party"
	className="client-party-create-dialog"
	{onCancel}
>
	<form
		onsubmit={(event) => {
			event.preventDefault();
			if (name.trim().length > 0) onSubmit(name.trim(), { shareXp, shareLoot });
		}}
	>
		{#if queuedInvite !== null}
			<p>
				{#if queuedInvite.name !== null}
					Create a party to invite <strong>{queuedInvite.name}</strong>.
				{:else}
					Create a party to send your invitation.
				{/if}
			</p>
		{/if}
		<label class="name-field"
			>Party name <input
				class="ui-input"
				bind:this={nameInput}
				bind:value={name}
				required
				autocomplete="off"
			/></label
		>
		<fieldset class="ui-fieldset">
			<legend>Sharing</legend>
			<label class="ui-checkbox"
				><input type="checkbox" bind:checked={shareXp} />Share XP and luminance</label
			>
			<label class="ui-checkbox"
				><input type="checkbox" bind:checked={shareLoot} />Share loot</label
			>
		</fieldset>
		<p>Sharing settings apply when this party is created.</p>
		<div class="ui-dialog-actions">
			<button class="ui-button" type="button" onclick={onCancel}>Cancel</button>
			<button
				class="ui-button"
				type="submit"
				disabled={name.trim().length === 0}
				>{queuedInvite !== null ? "Create & Invite" : "Create Party"}</button
			>
		</div>
	</form>
</UiDialog>

<style>
	@layer components {
		form,
		fieldset,
		.name-field {
			display: grid;
			gap: 0.75rem;
		}
		p {
			color: var(--ui-color-muted);
			margin: 0;
		}
	}
</style>
