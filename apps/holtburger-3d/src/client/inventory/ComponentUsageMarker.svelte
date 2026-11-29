<script lang="ts">
	import SpellIcon from "../../assets/icons/hud-spells.svg?component";
	const {
		names,
		id,
	}: { readonly names: readonly string[]; readonly id?: string } = $props();
	const label = $derived(`Used by spells on your bars: ${names.join(", ")}`);
</script>

<span class="component-usage" {id} title={label} role="img" aria-label={label}>
	<SpellIcon />
</span>

<style>
	@layer components {
		.component-usage {
			display: inline-block;
			width: 0.9rem;
			height: 0.9rem;
			margin-inline-start: 0.25rem;
			color: var(--ui-color-muted);
			vertical-align: text-bottom;
		}
	}
</style>
