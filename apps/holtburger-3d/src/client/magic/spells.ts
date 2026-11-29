import { z } from "zod";
import type { SpellSearch } from "./spell-search";
import type {
	SpellDetails,
	SpellComponentReference,
	SpellReference,
	SpellReferences,
} from "./spell-references";
import type {
	UiIconOwner,
	UiIconRepository,
} from "../widgets/ui-icon-repository";
import type { ClientLifecycleSession } from "../session/lifecycle-session";

const u32 = z.number().int().nonnegative().max(0xffff_ffff);
/** Caller correlation and spell identity; no gameplay mutation is implied. */
export const spellInspectionQuerySchema = z
	.object({ sequence: u32, spellId: u32.refine((id) => id > 0) })
	.strict();
/** Character-bound invalidation token, independent of window lifetime. */
export const spellInspectionContextSchema = z
	.object({
		revision: z.number().int().nonnegative().safe(),
		player: u32.nullable(),
	})
	.strict();
const spellFormulaSchema = z.discriminatedUnion("kind", [
	z.object({ kind: z.literal("pending") }).strict(),
	z
		.object({ kind: z.literal("ready"), components: z.array(u32).length(8) })
		.strict(),
	z.object({ kind: z.literal("failed"), detail: z.string().min(1) }).strict(),
]);

/** Effective formulas evaluated against one character context. */
export const spellFormulaBatchSchema = z
	.object({
		context: spellInspectionContextSchema,
		formulas: z.record(z.string().regex(/^[1-9]\d*$/), spellFormulaSchema),
	})
	.strict();
export type SpellFormulaBatch = z.infer<typeof spellFormulaBatchSchema>;
/** Every reply carries the exact context used for evaluation. */
export const spellInspectionResultSchema = z
	.object({
		sequence: u32,
		spellId: u32,
		context: spellInspectionContextSchema,
		outcome: z.discriminatedUnion("kind", [
			z.object({ kind: z.literal("pending") }).strict(),
			z.object({ kind: z.literal("missing") }).strict(),
			z
				.object({
					kind: z.literal("ready"),
					rangeMetres: z.number().finite(),
					formula: spellFormulaSchema,
				})
				.strict(),
		]),
	})
	.strict();
export type SpellInspectionQuery = z.infer<typeof spellInspectionQuerySchema>;
export type SpellInspectionContext = z.infer<
	typeof spellInspectionContextSchema
>;
export type SpellInspectionResult = z.infer<typeof spellInspectionResultSchema>;

/** A list row retains identity even when its definition or artwork is unavailable. */
export interface SpellRow {
	/** Stable spell identity, including item spells outside the player's spellbook. */
	readonly id: number;
	/** Authored name or explicit missing-definition label. */
	readonly name: string;
	/** Available static examination facts, independent of artwork. */
	readonly details: SpellDetails | null;
	/** Consumer-owned icon reference or an actionable diagnostic. */
	readonly artwork:
		| { readonly kind: "icon"; readonly key: string }
		| { readonly kind: "failed"; readonly detail: string };
}

/** Resolve one compact spell row and acquire artwork for its actual display consumer. */
export function prepareSpellRow(
	reference: SpellReference,
	icons: UiIconRepository,
	owner: UiIconOwner,
): SpellRow {
	if (reference.kind !== "known")
		return {
			id: reference.id,
			name: `Spell ${reference.id}`,
			details: null,
			artwork: {
				kind: "failed",
				detail:
					reference.kind === "missing"
						? "Spell definition is missing."
						: reference.detail,
			},
		};
	return {
		id: reference.id,
		name: reference.name,
		details: reference.details,
		artwork:
			reference.artwork.kind === "ready"
				? { kind: "icon", key: icons.retain(owner, reference.artwork.spec) }
				: reference.artwork,
	};
}

/** Character-bound details or an explicit query failure. */
export type SpellInspectionDisplay =
	| SpellInspectionResult["outcome"]
	| { readonly kind: "failed"; readonly detail: string };

/** One shared usage lookup for the vendor catalog and target editor. */
export interface ComponentUsage {
	readonly byWcid: ReadonlyMap<number, readonly string[]>;
	readonly pending: boolean;
	readonly problem?: string;
}

/** App-local spell resources; display consumers keep independent artwork leases. */
export interface ClientSpellServices {
	/** Cold panel preferences survive remount for the current character. */
	search: SpellSearch;
	/** Authority snapshots and cold knowledge-change events. */
	readonly session: {
		state(): Pick<
			ReturnType<ClientLifecycleSession["state"]>,
			"knownSpells" | "playerGuid"
		>;
		subscribe: ClientLifecycleSession["subscribe"];
		/** Correlated read-only authority query. */
		querySpellInspection: ClientLifecycleSession["querySpellInspection"];
		spellFormulas: ClientLifecycleSession["spellFormulas"];
	};
	/** Each consumer retains its own prepared-artwork leases. */
	readonly icons: UiIconRepository;
	/** Resolve static definitions and keep requested known artwork warm for this character. */
	load(ids: readonly number[]): Promise<readonly SpellReference[]>;
	/** Resolve one immutable definition without acquiring an additional artwork lease. */
	reference(id: number): Promise<SpellReference>;
	/** Resolve ordered formula slots and retain known-spell artwork across collapse. */
	components(
		spellId: number,
		ids: readonly number[],
	): Promise<readonly SpellComponentReference[]>;
	componentDefinitions(): Promise<ReadonlyMap<number, SpellComponentReference>>;
	observeComponentUsage(
		ids: readonly number[],
		receive: (value: ComponentUsage) => void,
	): () => void;
	/** Observe a spell independently of other inspectors, until released. */
	inspect(
		id: number,
		receive: (value: SpellInspectionDisplay) => void,
	): () => void;
}

/** Retain lazily requested known-spell artwork independently of floating panel lifetime. */
export class ClientSpellState implements ClientSpellServices {
	/** App-local view state, unrelated to knowledge and icon leases. */
	search: SpellSearch = { text: "", tags: [] };
	readonly #owner: UiIconOwner;
	readonly #unsubscribe: () => void;
	/** Spell identities can share an image key; release only after its last known spell leaves. */
	readonly #keys = new Map<number, string>();
	/** Correlation allocation shared by independent consumers. */
	#inspectionSequence = 0;
	/** Per-spell owners preserve shared component keys independently. */
	readonly #componentOwners = new Map<number, UiIconOwner>();
	readonly #subscriptions = new Set<() => void>();
	#epoch = 0;
	/** Formula context changes do not retire immutable main spell artwork. */
	#formulaEpoch = 0;
	#contextRevision = -1;
	#disposed = false;

	constructor(
		readonly session: ClientSpellServices["session"],
		private readonly references: SpellReferences,
		readonly icons: UiIconRepository,
	) {
		this.#owner = icons.createOwner("persistent");
		this.#unsubscribe = session.subscribe((event) => {
			if (
				event.type === "spell-inspection-context" &&
				event.context.revision !== this.#contextRevision
			) {
				this.#contextRevision = event.context.revision;
				this.#formulaEpoch++;
				for (const owner of this.#componentOwners.values())
					this.icons.releaseOwner(owner);
				this.#componentOwners.clear();
			}
			if (
				event.type === "spells" ||
				event.type === "current-state" ||
				event.type === "lifecycle" ||
				event.type === "resyncing"
			)
				this.#reconcile();
		});
	}

	async load(ids: readonly number[]): Promise<readonly SpellReference[]> {
		if (this.#disposed) throw new Error("Spell state is disposed.");
		const epoch = this.#epoch;
		const references = await this.references.load(ids);
		if (this.#disposed || epoch !== this.#epoch) return references;
		const known = new Set(this.session.state().knownSpells);
		for (const reference of references) {
			if (
				known.has(reference.id) &&
				reference.kind === "known" &&
				reference.artwork.kind === "ready"
			)
				this.#keys.set(
					reference.id,
					this.icons.retain(this.#owner, reference.artwork.spec),
				);
		}
		return references;
	}

	async reference(id: number): Promise<SpellReference> {
		if (this.#disposed) throw new Error("Spell state is disposed.");
		const [reference] = await this.references.load([id]);
		if (reference === undefined)
			throw new Error(`Missing spell reference ${id}.`);
		return reference;
	}

	async components(
		spellId: number,
		ids: readonly number[],
	): Promise<readonly SpellComponentReference[]> {
		if (this.#disposed) throw new Error("Spell state is disposed.");
		const epoch = this.#formulaEpoch;
		const definitions = await this.references.components();
		const references = ids.map(
			(id): SpellComponentReference =>
				definitions.get(id) ?? {
					id,
					wcid: null,
					category: null,
					name: `Component ${id}`,
					artwork: {
						kind: "failed",
						detail: "Component definition is missing.",
					},
				},
		);
		if (
			this.#disposed ||
			epoch !== this.#formulaEpoch ||
			!this.session.state().knownSpells?.includes(spellId)
		)
			return references;
		const previous = this.#componentOwners.get(spellId);
		const owner = this.icons.createOwner("persistent");
		for (const reference of references) {
			if (reference.artwork.kind === "ready")
				this.icons.retain(owner, reference.artwork.spec);
		}
		this.#componentOwners.set(spellId, owner);
		if (previous !== undefined) this.icons.releaseOwner(previous);
		return references;
	}

	componentDefinitions(): Promise<
		ReadonlyMap<number, SpellComponentReference>
	> {
		return this.references.components();
	}

	observeComponentUsage(
		ids: readonly number[],
		receive: (value: ComponentUsage) => void,
	): () => void {
		if (this.#disposed) throw new Error("Spell state is disposed.");
		const distinct = [...new Set(ids)];
		if (distinct.length === 0) {
			receive({ byWcid: new Map(), pending: false });
			return () => {};
		}
		let generation = 0;
		let revision = -1;
		const refresh = () => {
			const request = ++generation;
			const player = this.session.state().playerGuid;
			receive({ byWcid: new Map(), pending: true });
			if (player === null) return;
			void Promise.all([
				this.session.spellFormulas(distinct),
				this.references.components(),
				this.references.load(distinct),
			])
				.then(([batch, definitions, references]) => {
					if (
						request !== generation ||
						this.#disposed ||
						batch.context.player !== player ||
						this.session.state().playerGuid !== player ||
						batch.context.revision < revision
					)
						return;
					revision = batch.context.revision;
					const byWcid = new Map<number, string[]>();
					let pending = false;
					let problem: string | undefined;
					for (const spell of references) {
						const formula = batch.formulas[spell.id];
						if (formula?.kind === "pending") pending = true;
						if (formula?.kind === "failed") problem ??= formula.detail;
						if (formula?.kind !== "ready" || spell.kind !== "known") continue;
						const templates = new Set(
							formula.components.map((id) => definitions.get(id)?.wcid),
						);
						for (const wcid of templates) {
							if (wcid == null) continue;
							const names = byWcid.get(wcid) ?? [];
							names.push(spell.name);
							byWcid.set(wcid, names);
						}
					}
					receive({ byWcid, pending, problem });
				})
				.catch((error: unknown) => {
					if (request === generation && !this.#disposed)
						receive({
							byWcid: new Map(),
							pending: false,
							problem: String(error),
						});
				});
		};
		const unsubscribe = this.session.subscribe((event) => {
			if (
				event.type === "spell-inspection-context" &&
				event.context.revision !== revision
			) {
				revision = event.context.revision;
				refresh();
			} else if (
				event.type === "current-state" ||
				event.type === "lifecycle" ||
				event.type === "resyncing"
			) {
				refresh();
			}
		});
		const release = () => {
			generation++;
			unsubscribe();
			this.#subscriptions.delete(release);
		};
		this.#subscriptions.add(release);
		refresh();
		return release;
	}

	inspect(
		id: number,
		receive: (value: SpellInspectionDisplay) => void,
	): () => void {
		if (this.#disposed) throw new Error("Spell state is disposed.");
		let released = false;
		let sequence = -1;
		let revision = -1;
		const refresh = () => {
			sequence = ++this.#inspectionSequence;
			receive({ kind: "pending" });
			if (this.session.state().knownSpells === null) return;
			const requested = sequence;
			void this.session
				.querySpellInspection({ sequence, spellId: id })
				.catch((error: unknown) => {
					if (!released && sequence === requested)
						receive({
							kind: "failed",
							detail: error instanceof Error ? error.message : String(error),
						});
				});
		};
		const unsubscribe = this.session.subscribe((event) => {
			if (event.type === "spell-inspection-context") {
				if (event.context.revision === revision) return;
				revision = event.context.revision;
				refresh();
			} else if (event.type === "spell-inspection-result") {
				const result = event.result;
				if (
					result.sequence !== sequence ||
					result.spellId !== id ||
					result.context.revision < revision
				)
					return;
				revision = result.context.revision;
				receive(result.outcome);
			} else if (
				event.type === "spells" ||
				event.type === "lifecycle" ||
				event.type === "resyncing" ||
				event.type === "current-state"
			)
				refresh();
		});
		const release = () => {
			if (released) return;
			released = true;
			unsubscribe();
			this.#subscriptions.delete(release);
		};
		this.#subscriptions.add(release);
		refresh();
		return release;
	}

	destroy(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#unsubscribe();
		for (const release of this.#subscriptions) release();
		this.#keys.clear();
		for (const owner of this.#componentOwners.values())
			this.icons.releaseOwner(owner);
		this.#componentOwners.clear();
		this.icons.releaseOwner(this.#owner);
	}

	#reconcile(): void {
		const ids = this.session.state().knownSpells;
		// A reset invalidates in-flight lookups even if the next character knows the same IDs.
		if (ids === null) {
			this.search = { text: "", tags: [] };
			this.#epoch++;
			this.#formulaEpoch++;
		}
		const known = new Set(ids);
		for (const [id, owner] of this.#componentOwners) {
			if (!known.has(id)) {
				this.icons.releaseOwner(owner);
				this.#componentOwners.delete(id);
			}
		}
		const previous = new Set(this.#keys.values());
		for (const id of this.#keys.keys()) {
			if (!known.has(id)) this.#keys.delete(id);
		}
		const retained = new Set(this.#keys.values());
		for (const key of previous) {
			if (!retained.has(key)) this.icons.release(this.#owner, key);
		}
	}
}
