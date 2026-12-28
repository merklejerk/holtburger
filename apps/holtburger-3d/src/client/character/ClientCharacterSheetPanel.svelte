<script lang="ts">
	import { progressionFeedback } from "./progression-feedback";
	import "./progression-feedback.css";
	import ClientStatArtwork from "./ClientStatArtwork.svelte";
	import ClientStatIcon from "./ClientStatIcon.svelte";
	import type { StatArtworkServices } from "./stat-artwork";
	import type { UiIconRepository } from "../widgets/ui-icon-repository";
	import { attributeSkillSynergies } from "./attribute-synergies";
	import { untrack } from "svelte";
	import ClientSpellsPanel from "../magic/ClientSpellsPanel.svelte";
	import UiQuantity from "../../app/ui/UiQuantity.svelte";
	import UiDialog from "../../app/ui/UiDialog.svelte";
	import { hudAttention } from "../../app/hud/hud-attention";
	import UiTabs from "../../app/ui/UiTabs.svelte";
	import UiTabPanel from "../../app/ui/UiTabPanel.svelte";
	import UpgradeTriangle from "../../assets/icons/character-upgrade-triangle.svg?component";
	import {
		formatQuantity,
		progressPercent,
	} from "../../app/ui/quantity-format";
	import {
		formatCharacterAge,
		formatCreationTimestamp,
		formatEnduranceTier,
		formatLuminanceAugmentation,
		formatMeleeMastery,
		formatRangedMastery,
		formatStandardAugmentation,
		formatSummoningMastery,
	} from "./character-info-format";
	import {
		progressionIntentKey,
		progressionTargetKey,
		type CharacterSheet,
		type ProgressionIntent,
		type ProgressionQuote,
		type StatTarget,
	} from "./character-sheet-contract";
	import { progressionUnavailableReason } from "./character-sheet-feedback";
	import type { ClientCharacterSheetState } from "./character-sheet-state";
	import type { ClientTimedEnchantments } from "../session/lifecycle-session";
	import { enchantmentKey } from "../magic/enchantments-view";
	import type { ClientSpellServices } from "../magic/spells";
	import type { SpellReference } from "../magic/spell-references";
	import { CLIENT_TUNING } from "../settings/tuning";

	interface Props {
		readonly owner: ClientCharacterSheetState;
		/** Static artwork uses the session repository without entering character snapshots. */
		readonly statArtwork: StatArtworkServices;
		readonly icons: UiIconRepository;
		/** Retained window visibility pauses hidden display polling. */
		readonly visible: boolean;
		/** Confirmed magic stance permits the spellbook's existing cast action. */
		readonly castEnabled: boolean;
		/** Submit a cast through the app's existing command owner. */
		readonly onCastSpell: (spellId: number) => void;
		readonly spells: ClientSpellServices | null;
		readonly enchantments: ClientTimedEnchantments | null;
	}
	const {
		owner,
		statArtwork,
		icons,
		spells,
		enchantments,
		visible,
		castEnabled,
		onCastSpell,
	}: Props = $props();
	const panelId = $props.id();
	/** App-local tab selection retains each panel's scroll and disclosure state. */
	let activeTab = $state<"progression" | "info" | "spells">("progression");
	/** Mount the resource-owning spellbook on its first selection and retain its local state. */
	let spellbookOpened = $state(false);
	const tabs = [
		{
			value: "progression",
			label: "Progression",
			id: `${panelId}-progression-tab`,
			panelId: `${panelId}-progression`,
		},
		{
			value: "info",
			label: "Info",
			id: `${panelId}-info-tab`,
			panelId: `${panelId}-info`,
		},
		{
			value: "spells",
			label: "Spells",
			id: `${panelId}-spells-tab`,
			panelId: `${panelId}-spells`,
		},
	] as const;
	type EffectStat =
		| {
				readonly kind: "resistance";
				readonly key: (typeof RESISTANCE_ROWS)[number]["field"];
		  }
		| { readonly kind: "armor" | "vitae" };
	const RESISTANCE_ROWS = [
		{ label: "Slash resistance", field: "slash" },
		{ label: "Pierce resistance", field: "pierce" },
		{ label: "Bludgeon resistance", field: "bludgeon" },
		{ label: "Fire resistance", field: "fire" },
		{ label: "Cold resistance", field: "cold" },
		{ label: "Acid resistance", field: "acid" },
		{ label: "Electric resistance", field: "electric" },
		{ label: "Nether resistance", field: "nether" },
	] as const;
	type Stat =
		| CharacterSheet["attributes"][number]
		| CharacterSheet["vitals"][number]
		| CharacterSheet["skills"][number]["stat"];
	type Modifier =
		CharacterSheet["attributes"][number]["breakdown"]["modifiers"]["contributions"][number];
	type Formula = NonNullable<
		CharacterSheet["vitals"][number]["breakdown"]["formula"]
	>;
	type SkillRow = CharacterSheet["skills"][number];
	// The panel is keyed to its session owner; this initial read closes the mount-to-poll gap.
	let display = $state.raw(untrack(() => owner.read()));
	/** One active-tab request; immutable reference caching belongs to the spell service. */
	type SpellLookup =
		| { readonly kind: "idle" | "loading" }
		| {
				readonly kind: "ready";
				/** Per-spell outcomes, including confirmed missing definitions and request failures. */
				readonly references: readonly SpellReference[];
		  }
		| {
				readonly kind: "failed";
				/** Request-wide failure displayed alongside the retry control. */
				readonly detail: string;
		  };
	let spellLookup = $state.raw<SpellLookup>({ kind: "idle" });
	const spellReferences = $derived(
		spellLookup.kind === "ready" ? spellLookup.references : [],
	);
	/** Explicit retries must not follow the character sheet's display polling cadence. */
	let spellRetry = $state(0);
	const spellLookupFailed = $derived(
		spellLookup.kind === "failed" ||
			spellReferences.some((reference) => reference.kind === "failed"),
	);
	// Only purchase-control hover and keyboard focus drive the shared cost readout.
	let hoveredAction = $state<string | null>(null);
	let focusedAction = $state<string | null>(null);
	/** Training review retains the exact quote whose credit cost the player sees. */
	let trainingReview = $state.raw<ProgressionQuote | null>(null);
	$effect(() => {
		if (
			trainingReview !== null &&
			(!visible ||
				activeTab !== "progression" ||
				!trainingQuoteCurrent(trainingReview, display))
		)
			trainingReview = null;
	});
	function trainingQuoteCurrent(
		quote: ProgressionQuote,
		snapshot: ReturnType<ClientCharacterSheetState["read"]>,
	): boolean {
		const evaluation = snapshot.evaluations.get(
			progressionIntentKey(quote.quote.intent),
		);
		return (
			snapshot.progressionUnavailable === null &&
			evaluation !== undefined &&
			"Ok" in evaluation.result &&
			evaluation.result.Ok === quote
		);
	}
	function confirmTraining(): void {
		const quote = trainingReview;
		trainingReview = null;
		// Recheck the session owner synchronously: display polling can lag invalidation.
		if (quote !== null && trainingQuoteCurrent(quote, owner.read()))
			void owner.purchase(quote);
	}
	$effect(() => {
		if (!visible) return;
		const source = owner;
		const refresh = () => {
			const next = source.read();
			if (next.revision !== display.revision) display = next;
		};
		// The comparison reads display; snapshots must not own this timer's lifetime.
		untrack(refresh);
		const timer = window.setInterval(
			refresh,
			CLIENT_TUNING.characterSheet.displayIntervalMs,
		);
		return () => window.clearInterval(timer);
	});

	const sheet = $derived(display.sheet);
	const titleSelection = $derived(sheet?.titleSelection ?? null);
	const titleEntries = $derived(
		(titleSelection?.entries ?? [])
			.filter((entry) => entry.id !== 0)
			.toSorted(
				(a, b) => titleLabel(a).localeCompare(titleLabel(b)) || a.id - b.id,
			),
	);
	const selectedTitleListed = $derived(
		titleEntries.some((entry) => entry.id === titleSelection?.selectedId),
	);
	function titleLabel(entry: {
		readonly id: number;
		readonly name: string | null;
	}): string {
		return entry.name ?? `Unknown title (ID ${entry.id})`;
	}
	const skills = $derived(
		(sheet?.skills ?? [])
			.filter((row) => row.availableInEor)
			.toSorted((a, b) =>
				name(a.stat.skill_type).localeCompare(name(b.stat.skill_type)),
			),
	);
	const attributeSynergies = $derived(
		attributeSkillSynergies(skills.map((row) => row.stat)),
	);
	const synergyNumber = new Intl.NumberFormat(undefined, {
		maximumFractionDigits: 2,
	});
	const specializedSkills = $derived(
		skills.filter((row) => row.stat.training === "Specialized"),
	);
	const trainedSkills = $derived(
		skills.filter((row) => row.stat.training === "Trained"),
	);
	const untrainedSkills = $derived(
		skills.filter(
			(row) =>
				row.stat.training === "Untrained" || row.stat.training === "Unusable",
		),
	);

	function name(value: string): string {
		return value.replace(/Attr$/, "").replace(/([a-z])([A-Z])/g, "$1 $2");
	}
	function effectGroups(stat: EffectStat) {
		if (enchantments === null) return [];
		if (stat.kind === "vitae") {
			return enchantments.resolved.instances
				.filter((instance) => instance.kind === "vitae")
				.map((instance) => ({ effective: instance.key, overridden: [] }));
		}
		return enchantments.resolved.groups.filter(
			(group) =>
				group.affectedStat.kind === stat.kind &&
				("key" in stat
					? "key" in group.affectedStat && group.affectedStat.key === stat.key
					: true),
		);
	}
	function effectLines(stat: EffectStat): string[] {
		if (enchantments === null) return [];
		const instances = new Map(
			enchantments.resolved.instances.map((instance) => [
				enchantmentKey(instance.key),
				instance,
			]),
		);
		const describe = (
			key: { readonly spellId: number; readonly layer: number },
			operation: "additive" | "multiplicative" | "other",
		): string => {
			const instance = instances.get(enchantmentKey(key));
			const label = spellLabel(key.spellId);
			if (instance === undefined) return label;
			const modifier =
				operation === "additive"
					? `${instance.statModValue >= 0 ? "+" : ""}${instance.statModValue}`
					: operation === "multiplicative"
						? `×${instance.statModValue}`
						: `modifier ${instance.statModValue}`;
			return `${label}: ${modifier}`;
		};
		return effectGroups(stat).map((group) => {
			const operation =
				"operation" in group ? group.operation : "multiplicative";
			return describe(group.effective, operation);
		});
	}
	function defenseEffectLines(stat: EffectStat): string[] {
		if (enchantments === null) return ["Effect details are unavailable"];
		const lines = effectLines(stat);
		return lines.length > 0 ? lines : ["No active effects"];
	}
	function targetPending(target: StatTarget): boolean {
		const key = progressionTargetKey(target);
		return (
			display.pendingTargets.has(key) ||
			(sheet?.guardedTargets.some(
				(candidate) => progressionTargetKey(candidate) === key,
			) ??
				false)
		);
	}
	function action(
		intent: ProgressionIntent,
		target: StatTarget,
		label: string,
	): {
		readonly key: string;
		readonly label: string;
		/** Structured cost lets the quantity component own display formatting. */
		readonly cost: {
			/** Exact amount quoted by progression evaluation. */
			readonly quantity: number;
			/** Currency consumed by this action. */
			readonly unit: "XP" | "credits";
		} | null;
		readonly disabled: boolean;
		readonly reason: string;
		readonly purchase: () => void;
	} {
		const evaluation = display.evaluations.get(progressionIntentKey(intent));
		const pending = targetPending(target);
		const quote =
			evaluation?.result && "Ok" in evaluation.result
				? evaluation.result.Ok
				: null;
		let cost: ReturnType<typeof action>["cost"] =
			quote === null
				? null
				: "Train" in intent
					? { quantity: quote.quote.credits_spent, unit: "credits" }
					: { quantity: quote.quote.xp_spent, unit: "XP" };
		if (
			cost === null &&
			evaluation?.result &&
			"Err" in evaluation.result &&
			typeof evaluation.result.Err === "object" &&
			"World" in evaluation.result.Err
		) {
			const reason = evaluation.result.Err.World;
			if (typeof reason === "object" && "InsufficientXp" in reason)
				cost = { quantity: reason.InsufficientXp.required, unit: "XP" };
			else if (typeof reason === "object" && "InsufficientCredits" in reason)
				cost = {
					quantity: reason.InsufficientCredits.required,
					unit: "credits",
				};
		}
		const rankGain =
			quote !== null && "RaiseMax" in intent
				? quote.quote.resulting_ranks - quote.quote.target_state.ranks
				: null;
		const actionLabel = rankGain === null ? label : `+${rankGain}`;
		const description =
			"RaiseMax" in intent ? `Raise maximum (${actionLabel})` : actionLabel;
		return {
			key: progressionIntentKey(intent),
			label: actionLabel,
			cost,
			disabled:
				display.progressionUnavailable !== null || pending || quote === null,
			reason:
				display.progressionUnavailable ??
				(pending
					? "Awaiting a server update for this stat"
					: evaluation?.result && "Err" in evaluation.result
						? progressionUnavailableReason(evaluation.result.Err)
						: cost === null
							? "Calculating cost…"
							: `${description}${"Train" in intent ? " after confirmation" : " immediately"} for ${formatQuantity(cost.quantity)} ${cost.unit}`),
			purchase: () => {
				if (quote === null) return;
				if ("Train" in intent) trainingReview = quote;
				else void owner.purchase(quote);
			},
		};
	}
	function raiseActions(target: StatTarget) {
		const single = action({ Raise: { target, ranks: 1 } }, target, "+1");
		const ten = action({ Raise: { target, ranks: 10 } }, target, "+10");
		// Keep the next-rank cost visible even when the player cannot afford it.
		const fixed = ten.disabled ? [single] : [single, ten];
		const max = action({ RaiseMax: { target } }, target, "+MAX");
		// A maximum purchase needs its own control only when its quoted gain is distinct.
		return max.disabled || fixed.some((button) => button.label === max.label)
			? fixed
			: [...fixed, max];
	}
	function appliedFormula(stat: Stat): Formula | null {
		if (!("formula" in stat.breakdown)) return null;
		const formula = stat.breakdown.formula;
		if (formula === null || typeof formula === "string") return null;
		return "Applied" in formula ? formula.Applied : formula;
	}
	function modifierLine(modifier: Modifier, source?: string): string {
		const label = spellLabel(modifier.effective.spellId);
		const value =
			modifier.operation === "additive"
				? `${modifier.value >= 0 ? "+" : ""}${modifier.value}`
				: modifier.operation === "multiplicative"
					? `×${modifier.value}`
					: `modifier ${modifier.value}`;
		return `${label}${source === undefined ? "" : ` (via ${source})`}: ${value}`;
	}
	function detailLines(stat: Stat): string[] {
		const lines: string[] = [];
		const formula = appliedFormula(stat);
		if (formula !== null) {
			const numerator =
				formula.second === null
					? name(formula.first.attribute)
					: `${name(formula.first.attribute)} + ${name(formula.second.attribute)}`;
			const expression =
				formula.divisor === 1
					? numerator
					: `${formula.second === null ? numerator : `(${numerator})`} ÷ ${formula.divisor}`;
			lines.push(`Formula: ${expression}`);
		}
		const startingValue = "start" in stat ? stat.start : stat.init;
		if (startingValue !== 0) lines.push(`Starting value: ${startingValue}`);
		if (formula !== null) {
			for (const input of [
				formula.first,
				...(formula.second === null ? [] : [formula.second]),
			]) {
				for (const modifier of input.modifiers)
					lines.push(modifierLine(modifier, name(input.attribute)));
			}
		}
		for (const modifier of stat.breakdown.modifiers.contributions)
			lines.push(modifierLine(modifier));
		if ("vitae" in stat.breakdown) {
			const vitaePenaltyPercent = Math.round((1 - stat.breakdown.vitae) * 100);
			if (vitaePenaltyPercent !== 0)
				lines.push(`Vitae penalty: -${vitaePenaltyPercent}%`);
		}
		if ("wide_modifiers" in stat.breakdown) {
			for (const modifier of stat.breakdown.wide_modifiers)
				lines.push(
					modifierLine(
						modifier,
						modifier.channel === "attackSkills"
							? "attack skills"
							: "defense skills",
					),
				);
		}
		return lines;
	}
	function modifierSpellIds(stat: Stat): number[] {
		const ids: number[] = [];
		const add = (modifiers: readonly Modifier[]) => {
			for (const modifier of modifiers) ids.push(modifier.effective.spellId);
		};
		add(stat.breakdown.modifiers.contributions);
		const formula = appliedFormula(stat);
		if (formula !== null) {
			add(formula.first.modifiers);
			if (formula.second !== null) add(formula.second.modifiers);
		}
		if ("wide_modifiers" in stat.breakdown) add(stat.breakdown.wide_modifiers);
		return [...new Set(ids)];
	}
	// Depend on identity rather than snapshot revision: modifier values can change without a lookup.
	const spellIdSignature = $derived.by(() => {
		if (sheet === null || activeTab === "spells") return "";
		const ids =
			activeTab === "progression"
				? [
						...sheet.attributes,
						...sheet.vitals,
						...skills.map((row) => row.stat),
					].flatMap(modifierSpellIds)
				: [
						...effectGroups({ kind: "armor" }).map(
							(group) => group.effective.spellId,
						),
						...RESISTANCE_ROWS.flatMap(({ field }) =>
							effectGroups({ kind: "resistance", key: field }).map(
								(group) => group.effective.spellId,
							),
						),
						...(sheet.vitae !== 1
							? effectGroups({ kind: "vitae" }).map(
									(group) => group.effective.spellId,
								)
							: []),
					];
		return [...new Set(ids)].sort((a, b) => a - b).join(",");
	});

	$effect(() => {
		const service = spells;
		const signature = spellIdSignature;
		// A retry reruns this request even when its spell identities are unchanged.
		void spellRetry;
		spellLookup = { kind: "idle" };
		if (!visible || signature === "") return;
		if (service === null) {
			spellLookup = {
				kind: "failed",
				detail: "Spell-reference service is unavailable.",
			};
			return;
		}
		let active = true;
		spellLookup = { kind: "loading" };
		void service
			.load(signature.split(",").map(Number))
			.then((references) => {
				if (!active) return;
				spellLookup = { kind: "ready", references };
			})
			.catch((error: unknown) => {
				if (!active) return;
				spellLookup = {
					kind: "failed",
					detail: error instanceof Error ? error.message : String(error),
				};
			});
		return () => {
			active = false;
		};
	});

	function spellLabel(id: number): string {
		const reference = spellReferences.find((candidate) => candidate.id === id);
		if (reference?.kind === "known") return reference.name;
		if (reference?.kind === "missing")
			return `Spell ${id} (definition missing)`;
		if (reference?.kind === "failed")
			return `Spell ${id} (lookup failed: ${reference.detail})`;
		return `Spell ${id}`;
	}
</script>

{#snippet spellFeedback()}
	{#if spellLookup.kind === "loading"}
		<p role="status" class="feedback">Loading spell names…</p>
	{:else if spellLookupFailed}
		<p role="status" class="feedback">
			{spellLookup.kind === "failed"
				? spellLookup.detail
				: "Unable to load some spell names. See the affected modifiers for details."}
			<button class="ui-button" onclick={() => spellRetry++}
				>Retry spell names</button
			>
		</p>
	{/if}
{/snippet}

{#snippet actionButtons(
	statName: string,
	buttons: ReturnType<typeof raiseActions>,
)}
	{#if buttons.length > 0 && buttons.every((button) => button.disabled && button.cost === null && button.reason === buttons[0].reason)}
		<span class="action-status">{buttons[0].reason}</span>
	{:else if buttons.length > 0}
		{@const selected =
			buttons.find((button) => button.key === hoveredAction) ??
			buttons.find((button) => button.key === focusedAction) ??
			buttons[0]}
		<span class="actions">
			{#each buttons as button}
				<button
					type="button"
					disabled={button.disabled}
					title={button.reason}
					aria-label={`${statName} ${button.label}: ${button.reason}`}
					class="ui-stat-action"
					class:active={selected.key === button.key}
					onpointerenter={() => (hoveredAction = button.key)}
					onpointerleave={() => (hoveredAction = null)}
					onfocus={() => (focusedAction = button.key)}
					onblur={() => (focusedAction = null)}
					onclick={button.purchase}
				>
					<span class="ui-stat-action-shape" aria-hidden="true"
						><UpgradeTriangle /></span
					>
					<span class="ui-stat-action-label">{button.label}</span>
				</button>
			{/each}
			<small class="action-cost">
				{#if selected.cost !== null}
					<UiQuantity value={selected.cost.quantity} /> {selected.cost.unit}
				{:else}—{/if}
			</small>
		</span>
	{/if}
{/snippet}

{#snippet progressionHint(stat: Stat, buttons: ReturnType<typeof raiseActions>)}
	{#if stat.next_rank_xp === null && (!("training" in stat) || stat.training === "Trained" || stat.training === "Specialized")}
		<small class="rank-cap" title="Purchased rank cap reached">Max</small>
	{:else if buttons.some((button) => !button.disabled)}
		<span class="upgrade-indicator" aria-hidden="true">▲</span>
		<span class="sr-only">Upgrade available</span>
	{/if}
{/snippet}

{#snippet statValue(base: number, effective: number)}
	<strong class="progression-value"
		>{base}{#if effective !== base}<span
				class="stat-effect"
				class:increased={effective > base}
				class:decreased={effective < base}
			>
				→ {effective}</span
			>{/if}</strong
	>
{/snippet}

{#snippet skillRows(rows: readonly SkillRow[])}
	{#each rows as row (row.stat.skill_type)}
		{@const stat = row.stat}
		{@const target = { Skill: stat.skill_type } as const}
		{@const actions =
			stat.training === "Untrained"
				? [action({ Train: { skill: stat.skill_type } }, target, "Train")]
				: stat.training === "Unusable"
					? []
					: raiseActions(target)}
		{@const details = detailLines(stat)}
		<details
			class="stat-row"
			data-progression-target={progressionTargetKey(target)}
			name="character-stat"
		>
			<summary>
				<span
					><ClientStatIcon {target} />{name(
						stat.skill_type,
					)}{@render progressionHint(
						stat,
						actions,
					)}{#if stat.training === "Unusable"}
						<small>Unusable</small>
					{/if}</span
				>
				{@render statValue(stat.base, stat.current)}
			</summary>
			{@render actionButtons(name(stat.skill_type), actions)}
			{#if row.description !== null && row.description.length > 0}
				<p class="skill-description">{row.description}</p>
			{/if}
			{#if details.length > 0}
				<ul>
					{#each details as line}<li>{line}</li>{/each}
				</ul>
			{/if}
		</details>
	{/each}
{/snippet}

<ClientStatArtwork
	services={statArtwork}
	repository={icons}
	visible={visible && activeTab === "progression"}
>
	<section
		class="character-sheet ui-body ui-tabbed-panel"
		aria-label="Character sheet"
	>
		<UiTabs
			label="Character sheet tabs"
			{tabs}
			selected={activeTab}
			onSelect={(value) => {
				activeTab = value;
				if (value === "spells") spellbookOpened = true;
			}}
		/>
		<UiTabPanel
			id={`${panelId}-progression`}
			labelledBy={`${panelId}-progression-tab`}
			active={activeTab === "progression"}
			scroll={false}
		>
			<div
				class="progression-page"
				use:progressionFeedback={{
					owner,
					visible: visible && activeTab === "progression",
					revision: display.revision,
				}}
			>
				<div class="progression-scroll">
					{#if sheet === null}
						<p role="status">Waiting for character details…</p>
					{:else}
						<header class="progression-summary">
							<div class="character-identity">
								<div
									class="level-emblem"
									aria-label={`Level ${sheet.level.level}`}
								>
									<small>Level</small><strong>{sheet.level.level}</strong>
								</div>
								<div class="identity-text">
									<strong class="character-name"
										>{sheet.name ?? "Character"}</strong
									>{#if titleSelection === null && sheet.title}<span
											class="character-title">{sheet.title}</span
										>{/if}
									<label
										>Title
										<select
											class="ui-input"
											aria-label="Character title"
											value={titleSelection?.selectedId ?? 0}
											disabled={titleSelection === null ||
												titleEntries.length === 0}
											onchange={(event) =>
												void owner.selectTitle(
													Number(event.currentTarget.value),
												)}
										>
											{#if titleSelection === null}
												<option value={0} disabled>Loading titles…</option>
											{:else if !selectedTitleListed}
												<option value={titleSelection.selectedId} disabled>
													{titleEntries.length === 0
														? "No earned titles"
														: titleSelection.selectedId === 0
															? "No title selected"
															: `Current title (ID ${titleSelection.selectedId})`}
												</option>
											{/if}
											{#each titleEntries as entry (entry.id)}
												<option value={entry.id}>{titleLabel(entry)}</option>
											{/each}
										</select>
									</label>
								</div>
							</div>
							{#if BigInt(sheet.level.xpForNextLevel) > 0n}
								<div class="progress-track">
									<div class="track-label">
										<span>Level {sheet.level.level + 1}</span><span
											><UiQuantity value={BigInt(sheet.level.xpIntoLevel)} /> / <UiQuantity
												value={BigInt(sheet.level.xpForNextLevel)}
											/> XP</span
										>
									</div>
									<progress
										class="ui-progress"
										aria-label="Level experience"
										max="100"
										value={progressPercent(
											BigInt(sheet.level.xpIntoLevel),
											BigInt(sheet.level.xpForNextLevel),
										)}
									></progress>
								</div>
							{/if}

							<!-- Retail reveals luminance at level 200 with nonzero capacity. -->
							{#if sheet.level.level >= 200 && sheet.maximumLuminance !== null && BigInt(sheet.maximumLuminance) > 0n}
								<div class="progress-track luminance-track">
									<div class="track-label">
										<span>Luminance</span><span
											><UiQuantity
												value={BigInt(sheet.level.availableLuminance)}
											/> / <UiQuantity
												value={BigInt(sheet.maximumLuminance)}
											/></span
										>
									</div>
									<progress
										class="ui-progress"
										aria-label="Luminance capacity"
										title="Available luminance versus storage capacity"
										max="100"
										value={progressPercent(
											BigInt(sheet.level.availableLuminance),
											BigInt(sheet.maximumLuminance),
										)}
									></progress>
								</div>
							{/if}
						</header>
						{@render spellFeedback()}
						<h2 class="ui-section-heading">Vitals</h2>
						{#each sheet.vitals as stat (stat.vital_type)}
							{@const target = { Vital: stat.vital_type } as const}
							{@const actions = raiseActions(target)}
							{@const details = detailLines(stat)}
							<details
								class="stat-row"
								data-progression-target={progressionTargetKey(target)}
								name="character-stat"
							>
								<summary>
									<span
										><ClientStatIcon {target} />Max {name(
											stat.vital_type,
										)}{@render progressionHint(stat, actions)}</span
									>
									{@render statValue(stat.base, stat.buffed_max)}
								</summary>
								{@render actionButtons(`Max ${name(stat.vital_type)}`, actions)}
								{#if details.length > 0}
									<ul>
										{#each details as line}<li>{line}</li>{/each}
									</ul>
								{/if}
							</details>
						{/each}
						<h2 class="ui-section-heading">Attributes</h2>
						{#each sheet.attributes as stat (stat.attr_type)}
							{@const target = { Attribute: stat.attr_type } as const}
							{@const actions = raiseActions(target)}
							{@const details = detailLines(stat)}
							{@const synergies = attributeSynergies.get(stat.attr_type)}
							<details
								class="stat-row"
								data-progression-target={progressionTargetKey(target)}
								name="character-stat"
							>
								<summary>
									<span
										><ClientStatIcon {target} />{name(
											stat.attr_type,
										)}{@render progressionHint(stat, actions)}</span
									>
									{@render statValue(stat.base, stat.current)}
								</summary>
								{@render actionButtons(name(stat.attr_type), actions)}
								{#if synergies !== undefined}
									<p class="ui-muted">
										Skill contributions per attribute point (before rounding and
										modifiers)
									</p>
									<ul aria-label={`${name(stat.attr_type)} skill synergies`}>
										{#each synergies as synergy (synergy.skill)}
											<li>
												<ClientStatIcon
													target={{ Skill: synergy.skill }}
												/>{name(synergy.skill)} × {synergyNumber.format(
													synergy.multiplier,
												)}
											</li>
										{/each}
									</ul>
								{/if}
								{#if details.length > 0}
									<ul>
										{#each details as line}<li>{line}</li>{/each}
									</ul>
								{/if}
							</details>
						{/each}
						{#if specializedSkills.length > 0}
							<h2 class="ui-section-heading">Specialized</h2>
							{@render skillRows(specializedSkills)}
						{/if}
						{#if trainedSkills.length > 0}
							<h2 class="ui-section-heading">Trained</h2>
							{@render skillRows(trainedSkills)}
						{/if}
						{#if untrainedSkills.length > 0}
							<details class="skill-group">
								<summary
									><h2 class="ui-section-heading">
										Untrained <small>({untrainedSkills.length})</small>
									</h2></summary
								>
								{@render skillRows(untrainedSkills)}
							</details>
						{/if}
					{/if}
				</div>
				{#if sheet !== null}
					<footer class="progression-balances">
						<div>
							<small>Available XP</small><strong
								use:hudAttention={sheet.level.unspentXp}
								><UiQuantity value={BigInt(sheet.level.unspentXp)} /></strong
							>
						</div>
						<div>
							<small>Skill credits</small><strong
								use:hudAttention={sheet.level.unspentSkillPoints}
								>{sheet.level.unspentSkillPoints}</strong
							>
						</div>
					</footer>
				{/if}
			</div>
		</UiTabPanel>
		<UiTabPanel
			id={`${panelId}-info`}
			labelledBy={`${panelId}-info-tab`}
			active={activeTab === "info"}
		>
			{#if sheet === null}
				<p role="status">Waiting for character details…</p>
			{:else}
				{@const info = sheet.info}
				{@render spellFeedback()}
				<h2 class="ui-section-heading">Innate Defenses</h2>
				<details class="stat-row" name="character-defense">
					<summary
						><span>Innate Armor</span><strong>{sheet.armor}</strong></summary
					>
					<ul>
						{#each defenseEffectLines({ kind: "armor" }) as line}<li>
								{line}
							</li>{/each}
					</ul>
				</details>
				{#each RESISTANCE_ROWS as resistance (resistance.field)}
					{@const resistancePercent = Math.round(
						(1 - sheet.resistances[resistance.field]) * 100,
					)}
					<details class="stat-row" name="character-defense">
						<summary
							><span>{resistance.label}</span><strong
								title="Damage reduction from this resistance. Negative values indicate vulnerability. Excludes armor and other damage modifiers; some attacks can bypass resistance."
								>{resistancePercent}%</strong
							></summary
						>
						<ul>
							{#each defenseEffectLines( { kind: "resistance", key: resistance.field } ) as line}<li
								>
									{line}
								</li>{/each}
						</ul>
					</details>
				{/each}
				{@const vitaePenaltyPercent = Math.round((1 - sheet.vitae) * 100)}
				{#if vitaePenaltyPercent !== 0}<details
						class="stat-row"
						name="character-defense"
					>
						<summary
							><span>Vitae Penalty</span><strong>{vitaePenaltyPercent}%</strong
							></summary
						>
						<ul>
							{#each defenseEffectLines({ kind: "vitae" }) as line}<li>
									{line}
								</li>{/each}
						</ul>
					</details>{/if}
				<h2 class="ui-section-heading">Endurance</h2>
				<dl class="info-list">
					<div>
						<dt>Natural Resistance</dt>
						<dd>{formatEnduranceTier(info.endurance.resistance)}</dd>
					</div>
					<div>
						<dt>Natural Regeneration</dt>
						<dd>{formatEnduranceTier(info.endurance.regeneration)}</dd>
					</div>
				</dl>

				<h2 class="ui-section-heading">Masteries</h2>
				<dl class="info-list">
					<div>
						<dt>Melee</dt>
						<dd>{formatMeleeMastery(info.masteries.melee)}</dd>
					</div>
					<div>
						<dt>Ranged</dt>
						<dd>{formatRangedMastery(info.masteries.ranged)}</dd>
					</div>
					<div>
						<dt>Summoning</dt>
						<dd>{formatSummoningMastery(info.masteries.summoning)}</dd>
					</div>
				</dl>

				{#if info.luminanceAugmentations.length > 0}
					<h2 class="ui-section-heading">Luminance Augmentations</h2>
					<dl class="info-list">
						{#each info.luminanceAugmentations as entry (entry.kind)}
							<div>
								<dt>{formatLuminanceAugmentation(entry.kind)}</dt>
								<dd>×{entry.count}</dd>
							</div>
						{/each}
					</dl>
				{/if}

				{#if info.augmentations.length > 0}
					<h2 class="ui-section-heading">Augmentations</h2>
					<dl class="info-list">
						{#each info.augmentations as entry (entry.kind)}
							<div>
								<dt>{formatStandardAugmentation(entry.kind)}</dt>
								<dd>×{entry.count}</dd>
							</div>
						{/each}
					</dl>
				{/if}

				<h2 class="ui-section-heading">Character Details</h2>
				<dl class="info-list">
					{#if info.creationTimestamp !== null}
						<div>
							<dt>Created</dt>
							<dd>{formatCreationTimestamp(info.creationTimestamp)}</dd>
						</div>
					{/if}
					{#if info.ageSeconds !== null}
						<div>
							<dt>Time in Dereth</dt>
							<dd>{formatCharacterAge(info.ageSeconds)}</dd>
						</div>
					{/if}
					<div>
						<dt>Deaths</dt>
						<dd>{info.deaths === 0 ? "Never" : info.deaths}</dd>
					</div>
					{#if info.enlightenment > 0}
						<div>
							<dt>Enlightenment</dt>
							<dd>{info.enlightenment}</dd>
						</div>
					{/if}
					<div>
						<dt>Chess Rank</dt>
						<dd>{info.chessRank}</dd>
					</div>
					<div>
						<dt>Fishing Skill</dt>
						<dd>{info.fishingSkill}</dd>
					</div>
				</dl>

				{#if sheet.attributes.length > 0}
					<h2 class="ui-section-heading">Innate Attributes</h2>
					<dl class="info-list">
						{#each sheet.attributes as attr (attr.attr_type)}
							<div>
								<dt>{name(attr.attr_type)}</dt>
								<dd>{attr.start}</dd>
							</div>
						{/each}
					</dl>
				{/if}
			{/if}
		</UiTabPanel>
		<UiTabPanel
			id={`${panelId}-spells`}
			labelledBy={`${panelId}-spells-tab`}
			active={activeTab === "spells"}
			scroll={false}
		>
			{#if spellbookOpened}
				{#if spells !== null}
					{#key spells}
						<ClientSpellsPanel
							{spells}
							visible={visible && activeTab === "spells"}
							{castEnabled}
							{onCastSpell}
						/>
					{/key}
				{:else}
					<p role="status">Waiting for spellbook…</p>
				{/if}
			{/if}
		</UiTabPanel>
	</section>

	{#if visible && activeTab === "progression" && trainingReview !== null && "Train" in trainingReview.quote.intent}
		<UiDialog
			className="client-skill-training-dialog"
			title="Train skill"
			initialFocus="[data-cancel-training]"
			onCancel={() => (trainingReview = null)}
		>
			<p>
				Train <strong>{name(trainingReview.quote.intent.Train.skill)}</strong>
				for
				<UiQuantity value={trainingReview.quote.credits_spent} /> skill credits?
			</p>
			<div class="ui-dialog-actions">
				<button
					class="ui-button"
					type="button"
					data-cancel-training
					onclick={() => (trainingReview = null)}>Cancel</button
				>
				<button class="ui-button" type="button" onclick={confirmTraining}
					>Train</button
				>
			</div>
		</UiDialog>
	{/if}
</ClientStatArtwork>

<style>
	@layer components {
		.character-sheet {
			overflow: hidden;
		}
		.progression-page {
			display: grid;
			grid-template-rows: minmax(0, 1fr) auto;
			height: 100%;
			min-height: 0;
		}
		.progression-scroll {
			min-height: 0;
			overflow: auto;
		}
		.progression-summary {
			display: grid;
			gap: 0.75rem;
			padding: 0.85rem;
			margin-bottom: 1rem;
			border: 1px solid var(--ui-panel-border-color, var(--ui-color-border));
			border-top: 2px solid var(--ui-color-accent);
			border-radius: 0.35rem;
			background: linear-gradient(
				135deg,
				color-mix(in srgb, var(--ui-color-accent) 14%, transparent),
				transparent
			);
		}
		.character-identity {
			display: flex;
			align-items: center;
			gap: 0.8rem;
		}
		.level-emblem {
			display: grid;
			flex-shrink: 0;
			place-items: center;
			width: max(3.3rem, 4em);
			min-height: max(3.3rem, 4em);
			border: 1px solid var(--ui-color-accent);
			border-radius: 50%;
			color: var(--ui-color-accent);
		}
		.level-emblem small {
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			text-transform: uppercase;
			align-self: end;
		}
		.level-emblem strong {
			font-size: calc(var(--ui-font-size-heading-1) * var(--ui-text-scale));
			line-height: 1.2;
			align-self: start;
		}
		.identity-text {
			display: grid;
			flex: 1;
			gap: 0.2rem;
			min-width: 0;
		}
		.identity-text label {
			display: grid;
			grid-template-columns: auto minmax(0, 1fr);
			align-items: center;
			gap: 0.4rem;
		}
		.identity-text select {
			min-width: 0;
			width: 100%;
		}
		.character-name {
			font-size: calc(var(--ui-font-size-heading-1) * var(--ui-text-scale));
			overflow-wrap: anywhere;
		}
		.character-title {
			color: var(--ui-color-accent);
			font-size: calc(var(--ui-font-size-body) * var(--ui-text-scale));
		}
		.progress-track {
			display: grid;
			gap: 0.3rem;
		}
		.track-label {
			display: flex;
			flex-wrap: wrap;
			justify-content: space-between;
			gap: 0.2rem 0.5rem;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			font-variant-numeric: tabular-nums;
		}
		.track-label span:first-child {
			font-weight: 600;
		}
		.luminance-track progress {
			color: var(--ui-character-luminance-color, var(--ui-color-success));
		}
		.progression-balances {
			padding-top: 0.6rem;
			border-top: 1px solid var(--ui-panel-border-color, var(--ui-color-border));
			display: grid;
			grid-template-columns: minmax(0, 1fr) auto;
			gap: 0.6rem;
		}
		.progression-balances > div {
			display: grid;
			gap: 0.2rem;
		}
		.progression-balances small {
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			opacity: 0.75;
		}
		.progression-balances strong {
			/* Keep the shared pulse centered on the count rather than its grid column. */
			justify-self: start;
			font-size: calc(var(--ui-font-size-body) * var(--ui-text-scale));
			font-variant-numeric: tabular-nums;
			overflow-wrap: anywhere;
		}
		.character-sheet .ui-section-heading {
			margin-top: 0.9rem;
		}
		.info-list {
			display: grid;
			gap: 0.25rem;
			margin: 0;
		}
		.info-list > div {
			display: flex;
			justify-content: space-between;
			gap: 0.75rem;
			font-size: calc(var(--ui-font-size-body) * var(--ui-text-scale));
		}
		.info-list dt {
			color: var(--ui-color-text-muted);
		}
		.info-list dd {
			margin: 0;
			font-weight: 600;
			text-align: right;
		}
		.stat-row {
			border-top: 1px solid var(--ui-panel-border-color, var(--ui-color-border));
			interpolate-size: allow-keywords;
		}
		.skill-group > summary {
			grid-template-columns: minmax(0, 1fr) auto;
			margin: 0.9rem 0 0.3rem;
			padding: 0;
		}
		.skill-group > summary .ui-section-heading {
			margin: 0;
		}
		.stat-row::details-content {
			block-size: 0;
			overflow: hidden;
			transition:
				block-size 180ms ease,
				content-visibility 180ms allow-discrete;
		}
		.stat-row[open]::details-content {
			block-size: auto;
		}
		summary {
			display: grid;
			grid-template-columns: minmax(6rem, 1fr) auto 1rem;
			gap: 0.4rem;
			align-items: center;
			padding: 0.45rem 0.35rem;
			cursor: pointer;
		}
		summary:hover,
		.stat-row[open] summary {
			background: color-mix(in srgb, var(--ui-color-text) 6%, transparent);
		}
		summary::marker {
			content: "";
		}
		summary::after {
			content: "⌄";
			font-size: 1rem;
			line-height: 1;
			opacity: 0.7;
			transition: transform 180ms ease;
		}
		.stat-row[open] summary::after,
		.skill-group[open] > summary::after {
			transform: rotate(180deg);
		}
		summary:focus-visible {
			outline: 2px solid var(--ui-color-focus);
			outline-offset: -2px;
		}
		summary strong {
			text-align: right;
		}
		summary small {
			font-weight: normal;
			opacity: 0.7;
		}
		.stat-row summary small {
			margin-left: 0.3rem;
		}
		.stat-effect.increased {
			color: var(--ui-character-buff-color, var(--ui-color-success));
		}
		.stat-effect.decreased {
			color: var(--ui-character-debuff-color, var(--ui-color-danger));
		}
		.upgrade-indicator {
			margin-left: 0.3rem;
			color: var(--ui-character-upgrade-color, var(--ui-color-success));
			font-size: 0.7rem;
			line-height: 1;
			text-shadow:
				0 0 0.3rem currentColor,
				0 0 0.7rem currentColor;
			vertical-align: 0.1em;
		}
		.actions {
			display: flex;
			align-items: center;
			gap: 0.25rem;
			margin: 0.15rem 0.35rem 0.55rem;
		}
		.action-status {
			display: block;
			margin: 0.15rem 0.35rem 0.55rem;
			font-size: calc(var(--ui-font-size-caption) * var(--ui-text-scale));
			opacity: 0.7;
		}
		.action-cost {
			min-width: 0;
			margin-left: auto;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			font-variant-numeric: tabular-nums;
			line-height: 1.1;
			opacity: 0.9;
			overflow-wrap: anywhere;
		}
		ul {
			margin: 0.2rem 0 0.7rem;
			padding-left: 1.4rem;
			font-size: calc(var(--ui-font-size-body) * var(--ui-text-scale));
		}
		.skill-description {
			margin: 0.2rem 0.35rem 0.7rem;
			font-style: italic;
			white-space: pre-line;
		}
		li {
			margin: 0.2rem 0;
		}
		.feedback {
			color: var(--ui-color-warning);
		}
		@media (prefers-reduced-motion: reduce) {
			.stat-row::details-content,
			summary::after {
				transition: none;
			}
		}
	}
</style>
