<script lang="ts">
	import { onMount, tick } from "svelte";
	import UiIcon from "../widgets/UiIcon.svelte";
	import type { UiIconDisplay } from "../widgets/ui-icon-repository";
	import type { ClientSpellServices } from "./spells";
	import type { SpellComponentReference } from "./spell-references";
	import { CLIENT_TUNING } from "../settings/tuning";

	const {
		spells,
		spellId,
		components,
	}: {
		readonly spells: ClientSpellServices;
		readonly spellId: number;
		readonly components: readonly number[];
	} = $props();
	/** Ordered slots retain duplicates; image displays are sampled at the shared icon cadence. */
	let rows = $state<
		readonly { reference: SpellComponentReference; key: string | null }[]
	>([]);
	let displays = $state<ReadonlyMap<string, UiIconDisplay>>(new Map());
	let failure = $state<string | null>(null);
	let loaded = $state(false);
	onMount(() => {
		let disposed = false;
		const owner = spells.icons.createOwner("display");
		let revision = -1;
		const sample = () => {
			if (revision === spells.icons.revision) return;
			revision = spells.icons.revision;
			displays = new Map(
				rows.flatMap((row) =>
					row.key === null
						? []
						: [[row.key, spells.icons.read(row.key)] as const],
				),
			);
		};
		void spells
			.components(
				spellId,
				components.filter((id) => id !== 0),
			)
			.then((references) => {
				if (disposed) return;
				rows = references.map((reference) => ({
					reference,
					key:
						reference.artwork.kind === "ready"
							? spells.icons.retain(owner, reference.artwork.spec)
							: null,
				}));
				loaded = true;
				revision = -1;
				sample();
			})
			.catch((error: unknown) => {
				if (!disposed)
					failure = error instanceof Error ? error.message : String(error);
			});
		const timer = setInterval(
			sample,
			CLIENT_TUNING.spells.iconDisplayIntervalMs,
		);
		return () => {
			disposed = true;
			clearInterval(timer);
			void tick().then(() => spells.icons.releaseOwner(owner));
		};
	});
</script>

{#snippet componentIcon(row: (typeof rows)[number])}
	<span class="component-icon" title={row.reference.name}>
		{#if row.key !== null}
			<UiIcon display={displays.get(row.key)} />
		{:else}<span>?</span>{/if}
	</span>
{/snippet}

<section aria-label="Spell formula">
	{#if failure !== null}<p>{failure}</p>
	{:else if !loaded}<p>Loading components…</p>
	{:else if rows.length > 0}
		<details>
			<summary>
				Components
				<span class="component-preview" aria-hidden="true">
					{#each rows as row}
						{@render componentIcon(row)}
					{/each}
				</span>
			</summary>
			<ul>
				{#each rows as row}
					<li>
						{@render componentIcon(row)}
						<span
							>{row.reference
								.name}{#if row.reference.artwork.kind === "failed"}<small
									>{row.reference.artwork.detail}</small
								>{/if}</span
						>
					</li>
				{/each}
			</ul>
		</details>
	{/if}
</section>

<style>
	@layer components {
		ul {
			list-style: none;
			padding: 0;
			margin: 0;
			display: grid;
			gap: var(--ui-spell-component-row-gap);
		}
		small {
			display: block;
		}
		section {
			border-top: 1px solid
				color-mix(in srgb, var(--ui-color-border) 30%, transparent);
			padding-top: 10px;
		}
		summary {
			cursor: pointer;
			font-weight: 600;
		}
		details[open] > summary {
			margin-bottom: 6px;
		}
		.component-preview {
			display: inline-flex;
			flex-wrap: wrap;
			align-items: center;
			vertical-align: middle;
			gap: var(--ui-spell-component-row-gap);
			margin-left: var(--ui-spell-component-label-gap);
		}
		details[open] .component-preview {
			display: none;
		}
		li {
			display: flex;
			align-items: center;
			gap: var(--ui-spell-component-label-gap);
		}
		.component-icon {
			flex: 0 0 var(--ui-spell-component-icon-size);
			width: var(--ui-spell-component-icon-size);
			height: var(--ui-spell-component-icon-size);
			display: grid;
			place-items: center;
		}
	}
</style>
