<script lang="ts">
	import { onMount, tick } from "svelte";
	import UiDialog from "../../app/ui/UiDialog.svelte";
	import CopyIcon from "../../assets/icons/copy.svg?component";
	import UiIcon from "../widgets/UiIcon.svelte";
	import { startUiIconDisplay } from "../widgets/ui-icon-display";
	import type { UiIconDisplay } from "../widgets/ui-icon-repository";
	import { CLIENT_TUNING } from "../settings/tuning";
	import type { ClientSpellServices, ComponentUsage } from "../magic/spells";
	import type { VendorSession } from "./vendor-state";
	import type { ComponentTargetSnapshot } from "./component-targets";
	import type { SpellComponentCategory } from "../magic/spell-references";
	import ComponentUsageMarker from "./ComponentUsageMarker.svelte";

	// Use first occurrence in the most common authored formula. Tapers can recur in later slots.
	const categoryLabels = [
		["scarab", "Scarabs"],
		["taper", "Tapers"],
		["herb", "Herbs"],
		["powder", "Powdered Gems"],
		["potion", "Potions"],
		["talisman", "Talismans"],
		["pea", "Peas"],
		[null, "Other Components"],
	] as const satisfies readonly (readonly [
		SpellComponentCategory | null,
		string,
	])[];

	/** A component target row uses the authored category when one is available. */
	interface ComponentRow {
		readonly wcid: number;
		readonly name: string;
		readonly category: SpellComponentCategory | null;
		readonly iconKey: string | null;
	}

	interface Props {
		readonly character: number;
		readonly session: VendorSession;
		readonly spells: ClientSpellServices;
		readonly usage: ComponentUsage;
		/** Whether any spell-bar tab has an assigned spell, independent of formula readiness. */
		readonly hasAssignedSpells: boolean;
		readonly onClose: () => void;
	}
	const {
		character,
		session,
		spells,
		usage,
		hasAssignedSpells,
		onClose,
	}: Props = $props();
	let snapshot = $state.raw<ComponentTargetSnapshot | null>(null);
	let rows = $state.raw<readonly ComponentRow[]>([]);
	let displays = $state.raw<ReadonlyMap<string, UiIconDisplay>>(new Map());
	let edits = $state<Record<number, string>>({});
	let search = $state("");
	let onlyUsed = $state(false);
	let saving = $state(false);
	let problem = $state<string | null>(null);
	let copyStatus = $state("");
	let disposed = false;
	let reading: Promise<void> | null = null;
	const saved = $derived(new Map(snapshot?.targets));
	const definitions = $derived(new Map(rows.map((row) => [row.wcid, row])));
	const matchesAssignedSpells = (wcid: number) =>
		!onlyUsed || usage.byWcid.has(wcid);
	const groups = $derived.by(() => {
		const text = search.trim().toLowerCase();
		const unknown = [...saved.keys()]
			.filter((wcid) => !definitions.has(wcid))
			.map((wcid): ComponentRow => ({
				wcid,
				name: `Component ${wcid}`,
				category: null,
				iconKey: null,
			}));
		const byCategory = new Map<ComponentRow["category"], ComponentRow[]>();
		for (const row of [...rows, ...unknown]) {
			if (
				!row.name.toLowerCase().includes(text) ||
				!matchesAssignedSpells(row.wcid)
			)
				continue;
			const group = byCategory.get(row.category);
			if (group === undefined) byCategory.set(row.category, [row]);
			else group.push(row);
		}
		return categoryLabels.flatMap(([category, label]) => {
			const group = byCategory.get(category);
			if (group === undefined) return [];
			group.sort(
				(a, b) =>
					Number(saved.has(b.wcid)) - Number(saved.has(a.wcid)) ||
					a.name.localeCompare(b.name),
			);
			return [{ label, rows: group }];
		});
	});
	const changes = $derived.by(() => {
		if (snapshot === null) return null;
		const quantities: [wcid: number, quantity: number][] = [];
		for (const [key, value] of Object.entries(edits)) {
			const wcid = Number(key);
			const quantity = parseTarget(value, snapshot.maxTarget);
			if (quantity === null) return null;
			if (quantity === (saved.get(wcid) ?? 0)) continue;
			if (quantity !== 0 && !definitions.has(wcid)) return null;
			quantities.push([wcid, quantity]);
		}
		return quantities;
	});

	function parseTarget(value: string, maximum: number): number | null {
		const quantity = Number(value);
		return value.trim() !== "" &&
			Number.isInteger(quantity) &&
			quantity >= 0 &&
			quantity <= maximum
			? quantity
			: null;
	}

	function copyTarget(
		category: SpellComponentCategory,
		destination: string,
		quantity: number,
	): void {
		const value = String(quantity);
		const next = { ...edits };
		for (const row of rows)
			if (row.category === category && matchesAssignedSpells(row.wcid))
				next[row.wcid] = value;
		edits = next;
		copyStatus = `Copied ${quantity.toLocaleString()} to ${destination}.`;
	}

	function readSnapshot(): Promise<void> {
		if (reading !== null) return reading;
		reading = session
			.componentTargets(character)
			.then((next) => {
				if (!disposed) snapshot = next;
			})
			.finally(() => {
				reading = null;
			});
		return reading;
	}

	async function save(): Promise<void> {
		if (changes === null || changes.length === 0 || saving) return;
		saving = true;
		problem = null;
		try {
			await reading;
			if (disposed) return;
			await session.setComponentTargets(character, {
				kind: "edit",
				quantities: changes,
			});
			if (!disposed) onClose();
		} catch (error) {
			if (disposed) return;
			problem = String(error);
			// The server action is one packet per edit. Rebase the draft after a partial send.
			try {
				await readSnapshot();
			} catch (readError) {
				if (!disposed) problem = `${problem} ${String(readError)}`;
			}
		} finally {
			if (!disposed) saving = false;
		}
	}

	onMount(() => {
		const icons = spells.icons;
		const owner = icons.createOwner("display");
		const display = startUiIconDisplay({
			repository: icons,
			intervalMs: CLIENT_TUNING.spells.iconDisplayIntervalMs,
			read: () => rows,
			keys: (current) =>
				current.flatMap((row) => (row.iconKey === null ? [] : [row.iconKey])),
			publish: (_current, images) => (displays = images),
		});
		const report = (error: unknown) => {
			if (!disposed) problem = String(error);
		};
		void Promise.all([spells.componentDefinitions(), readSnapshot()])
			.then(([catalog]) => {
				if (disposed) return;
				rows = [...catalog.values()].flatMap((entry) =>
					entry.wcid === null
						? []
						: [
								{
									wcid: entry.wcid,
									name: entry.name,
									category: entry.category,
									iconKey:
										entry.artwork.kind === "ready"
											? icons.retain(owner, entry.artwork.spec)
											: null,
								},
							],
				);
				display.refresh();
			})
			.catch(report);
		const unsubscribe = session.subscribe((event) => {
			if (
				event.type === "entities" &&
				snapshot?.stock.kind === "unavailable" &&
				!saving
			)
				void readSnapshot().catch(report);
		});
		return () => {
			disposed = true;
			unsubscribe();
			display.destroy();
			void tick().then(() => icons.releaseOwner(owner));
		};
	});
</script>

<UiDialog
	title="Component Targets"
	className="component-targets-dialog"
	initialFocus="input[type=search]"
	dismissOnBackdrop={!saving}
	onCancel={() => {
		if (!saving) onClose();
	}}
>
	<form
		novalidate
		onsubmit={(event) => {
			event.preventDefault();
			void save();
		}}
	>
		<div class="target-filters">
			<input
				class="ui-input"
				type="search"
				aria-label="Search components"
				placeholder="Search components"
				bind:value={search}
			/>
			<label class="ui-checkbox">
				<input type="checkbox" bind:checked={onlyUsed} /> Used by assigned spells
			</label>
		</div>
		{#if problem !== null}<p role="alert">{problem}</p>{/if}
		{#if onlyUsed && usage.problem !== undefined}<p role="status">
				{usage.problem}
			</p>{/if}
		{#if onlyUsed && usage.pending}<p role="status">
				Checking spell-bar components…
			</p>{/if}
		{#if snapshot === null}
			{#if problem === null}<p role="status">Loading component targets…</p>{/if}
		{:else}
			{#if snapshot.stock.kind === "unavailable"}<p role="status">
					{snapshot.stock.detail}
				</p>{/if}
			<div class="target-list">
				<table>
					<thead
						><tr
							><th scope="col">Component</th><th scope="col">Owned</th><th
								scope="col">Target</th
							></tr
						></thead
					>
					{#each groups as group (group.label)}
						{@const destination = `all ${onlyUsed ? "used " : ""}${group.label.toLowerCase()}`}
						<tbody>
							<tr>
								<th class="ui-section-heading" scope="rowgroup" colspan="3">
									{group.label}
								</th>
							</tr>
							{#each group.rows as row (row.wcid)}
								{@const usedBy = usage.byWcid.get(row.wcid)}
								{@const category = row.category}
								{@const value =
									edits[row.wcid] ?? String(saved.get(row.wcid) ?? 0)}
								{@const quantity = parseTarget(value, snapshot.maxTarget)}
								<tr>
									<th scope="row"
										><span class="component-name">
											{#if row.iconKey !== null}<span class="target-icon"
													><UiIcon display={displays.get(row.iconKey)} /></span
												>{/if}
											<span
												>{row.name}{#if usedBy !== undefined}<ComponentUsageMarker
														names={usedBy}
													/>{/if}</span
											>
										</span></th
									>
									<td
										>{snapshot.stock.kind === "ready"
											? (
													snapshot.stock.quantities[row.wcid] ?? 0
												).toLocaleString()
											: "—"}</td
									>
									<td
										><div class="target-control">
											<input
												class="ui-input"
												type="number"
												min="0"
												max={snapshot.maxTarget}
												step="1"
												aria-label={`Target for ${row.name}`}
												disabled={saving}
												{value}
												oninput={(event) => {
													edits[row.wcid] = event.currentTarget.value;
													copyStatus = "";
												}}
											/>
											{#if category !== null}
												<button
													type="button"
													class="ui-button ui-icon-button target-copy"
													aria-label={`Copy ${row.name} target to ${destination}`}
													title={`Copy to ${destination}`}
													disabled={saving || quantity === null}
													onclick={() => {
														if (quantity !== null)
															copyTarget(category, destination, quantity);
													}}><CopyIcon /></button
												>
											{/if}
										</div></td
									>
								</tr>
							{/each}
						</tbody>
					{/each}
				</table>
			</div>
			{#if groups.length === 0 && (!onlyUsed || !usage.pending)}<p
					role="status"
				>
					{onlyUsed && !hasAssignedSpells
						? "No spells are assigned to your spell bar."
						: "No matching components."}
				</p>{/if}
			{#if changes === null}<p role="status">
					Enter a whole number from 0 to {snapshot.maxTarget.toLocaleString()}.
					Unrecognized components can be cleared.
				</p>{/if}
		{/if}
		<div class="ui-dialog-actions">
			<div class="target-copy-status" role="status">{copyStatus}</div>
			<button
				class="ui-button"
				type="button"
				disabled={saving}
				onclick={onClose}>Cancel</button
			>
			<button
				class="ui-button"
				type="submit"
				disabled={saving || changes === null || changes.length === 0}
				>{saving ? "Saving…" : "Save"}</button
			>
		</div>
	</form>
</UiDialog>

<style>
	@layer components {
		:global(.component-targets-dialog) {
			--ui-dialog-width: 32rem;
		}
		form,
		.target-filters {
			display: grid;
			gap: var(--ui-overlay-gap);
		}
		.target-filters label {
			display: flex;
			align-items: center;
			gap: 0.4rem;
		}
		.target-list {
			max-block-size: min(44vh, 24rem);
			overflow: auto;
		}
		table {
			inline-size: 100%;
			text-align: start;
			border-collapse: collapse;
		}
		th,
		td {
			padding: 0.2rem 0.35rem;
			text-align: start;
		}
		tbody + tbody .ui-section-heading {
			padding-block-start: 0.6rem;
		}
		th[scope="row"] {
			font-weight: inherit;
		}
		.component-name {
			display: flex;
			gap: 0.4rem;
			align-items: center;
		}
		.target-icon {
			inline-size: 1.5rem;
			block-size: 1.5rem;
			flex: none;
		}
		input[type="number"] {
			inline-size: 5rem;
		}
		.target-control {
			display: flex;
			gap: 0.3rem;
		}
		.target-copy {
			inline-size: 1.5rem;
			flex: none;
		}
		.target-copy :global(svg) {
			inline-size: 1rem;
			block-size: 1rem;
		}
		.target-copy-status {
			align-self: center;
			margin-inline-end: auto;
		}
	}
</style>
