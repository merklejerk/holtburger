import type {
	ClientEntityFacts,
	ClientEntityLevel,
	ClientEntityMirror,
} from "./entity-mirror";
import type { ClientLifecycleSessionEvent } from "../session/lifecycle-session";
import type { ClientSelectedEntityTrackingStatus } from "./selection-tracking";
import { OUTDOOR_LANDBLOCK_WORLD_SIZE } from "../../lib/game/landblocks";

/** Identity facts and lifecycle; acquisition transports belong to their controllers. */
export interface ClientEntitySelectionLifecyclePort {
	/** Accepted identity and ownership facts, independent of rendered geometry. */
	readonly entities: Pick<ClientEntityMirror, "read">;
	/** Active trade offers admit partner items that have no world placement or player ownership. */
	tradeSnapshot(): {
		readonly trade: {
			readonly partner_side: { readonly items: readonly number[] };
		} | null;
	};
	/** Active vendor offers admit catalog items that do not enter the entity mirror. */
	vendorSnapshot(): {
		readonly offers: readonly { readonly guid: number }[];
	} | null;
	subscribe(listener: (event: ClientLifecycleSessionEvent) => void): () => void;
}

/** Selected-target retention evidence, independent of acquisition radius. */
export interface ClientEntitySelectionPresentationPort {
	selectedEntityTrackingStatus(
		guid: number,
	): ClientSelectedEntityTrackingStatus;
}

/** Inspector cells read current admission and recheck it when selecting a retained subject. */
export type ClientInspectionItemSelection = Pick<
	ClientEntitySelection,
	"readSelectableItem" | "selectInspectedItem"
>;

/** Sole selected-identity owner and arbiter of competing acquisition intents. */
export class ClientEntitySelection {
	readonly #lifecycle: ClientEntitySelectionLifecyclePort;
	readonly #presentation: () => ClientEntitySelectionPresentationPort | null;
	readonly #listeners = new Set<(guid: number | null) => void>();
	readonly #externalListeners = new Set<() => void>();
	readonly #unsubscribe: () => void;
	/** Current selected identity, independent of remembered give intent. */
	#selected: number | null = null;
	/** Latest selected identity admitted by world-owned give eligibility. */
	#lastGiveRecipient: number | null = null;
	#intent = Symbol("initial selection");
	#destroyed = false;

	constructor(options: {
		readonly lifecycle: ClientEntitySelectionLifecyclePort;
		readonly presentation: () => ClientEntitySelectionPresentationPort | null;
	}) {
		this.#lifecycle = options.lifecycle;
		this.#presentation = options.presentation;
		this.#unsubscribe = options.lifecycle.subscribe((event) => {
			const lifecycle =
				event.type === "current-state"
					? event.state.lifecycle
					: event.type === "lifecycle"
						? event.lifecycle
						: null;
			if (lifecycle !== null && lifecycle.kind !== "in-world") {
				this.#lastGiveRecipient = null;
				this.select(null);
			}
			if (event.type === "resyncing" || event.type === "current-state")
				this.beginAcquisition("external");
			if (
				event.type === "entities" ||
				event.type === "current-state" ||
				event.type === "vendor-approached" ||
				event.type === "vendor-snapshot"
			)
				this.maintainSelection();
		});
	}

	selectedGuid(): number | null {
		return this.#selected;
	}

	/** Latest selected eligible give target, retained through ordinary deselection. */
	lastGiveRecipientGuid(): number | null {
		return this.#lastGiveRecipient;
	}

	subscribe(listener: (guid: number | null) => void): () => void {
		this.#listeners.add(listener);
		return () => this.#listeners.delete(listener);
	}

	/** External intent resets cycling even when selected identity does not change. */
	subscribeExternalIntent(listener: () => void): () => void {
		this.#externalListeners.add(listener);
		return () => this.#externalListeners.delete(listener);
	}

	/** Supersede old work before sampling; a no-result action still expresses newer intent. */
	beginAcquisition(source: "external" | "cycle"): symbol {
		this.#intent = Symbol(source);
		if (!this.#destroyed && source === "external")
			for (const listener of this.#externalListeners) listener();
		return this.#intent;
	}

	isCurrentAcquisition(intent: symbol): boolean {
		return !this.#destroyed && intent === this.#intent;
	}

	commitAcquisition(intent: symbol, guid: number | null): void {
		if (this.isCurrentAcquisition(intent)) this.#publish(guid);
	}

	select(guid: number | null): void {
		if (this.#destroyed) return;
		this.commitAcquisition(this.beginAcquisition("external"), guid);
	}

	/** Clear selection only when it still matches one of the retired identities. */
	clearIfSelected(guids: ReadonlySet<number>): void {
		if (
			this.#destroyed ||
			this.#selected === null ||
			!guids.has(this.#selected)
		)
			return;
		this.select(null);
	}

	/** Acquire a roster target only from known local facts, leaving unavailable targets unchanged. */
	selectKnownEntity(guid: number): boolean {
		if (this.#destroyed) return false;
		const intent = this.beginAcquisition("external");
		const read = this.#lifecycle.entities.read();
		if (read.kind === "pending") return false;
		const entity = read.level.entities.get(guid);
		if (entity === undefined || !this.#canSelectWorldEntity(read.level, entity))
			return false;
		this.commitAcquisition(intent, guid);
		return true;
	}

	/** Current selectable facts; retained appraisal alone never authorizes selection. */
	readSelectableItem(guid: number): ClientEntityFacts | null {
		if (this.#destroyed) return null;
		const read = this.#lifecycle.entities.read();
		if (read.kind === "pending") return null;
		const entity = read.level.entities.get(guid);
		return entity !== undefined &&
			(this.#canSelectContentsEntity(read.level, entity) ||
				this.#canSelectWorldEntity(read.level, entity))
			? entity
			: null;
	}

	/** Explicit inspection references select without toggling or changing the examined subject. */
	selectInspectedItem(guid: number): boolean {
		if (this.#destroyed) return false;
		const intent = this.beginAcquisition("external");
		if (this.readSelectableItem(guid) === null) return false;
		this.commitAcquisition(intent, guid);
		return true;
	}

	/** Select the authoritative local identity, including when it is not realized. */
	selectSelf(): void {
		if (this.#destroyed) return;
		const intent = this.beginAcquisition("external");
		const read = this.#lifecycle.entities.read();
		if (read.kind === "current" && read.level.playerGuid !== null)
			this.commitAcquisition(intent, read.level.playerGuid);
	}

	/** Select owned or accessible external contents (including active vendor offers) using accepted facts. */
	selectContentsItem(guid: number, mode: "toggle" | "select"): void {
		if (this.#destroyed) return;
		this.beginAcquisition("external");
		const read = this.#lifecycle.entities.read();
		if (read.kind === "pending") return;
		const entity = read.level.entities.get(guid);
		if (
			(entity !== undefined &&
				this.#canSelectContentsEntity(read.level, entity)) ||
			this.#hasVendorOffer(guid)
		)
			this.#publish(mode === "toggle" && this.#selected === guid ? null : guid);
	}

	#hasVendorOffer(guid: number): boolean {
		return (
			this.#lifecycle
				.vendorSnapshot()
				?.offers.some((offer) => offer.guid === guid) ?? false
		);
	}

	#canSelectContentsEntity(
		level: ClientEntityLevel,
		entity: ClientEntityFacts,
	): boolean {
		return (
			entity.description.kind === "known" &&
			(entity.ownedByPlayer ||
				entity.worldContainerContent ||
				entity.guid === level.playerGuid ||
				(level.worldContainer.kind === "open" &&
					entity.guid === level.worldContainer.root) ||
				(this.#lifecycle
					.tradeSnapshot()
					.trade?.partner_side.items.includes(entity.guid) ??
					false))
		);
	}

	#canSelectWorldEntity(
		level: ClientEntityLevel,
		entity: ClientEntityFacts,
	): boolean {
		return (
			entity.description.kind === "known" &&
			(entity.guid === level.playerGuid ||
				entity.scenePlacement !== "unavailable") &&
			!this.#beyondRetentionDistance(entity.guid)
		);
	}

	/** Maintain identity from semantic facts; presentation contributes measured distance only. */
	maintainSelection(): void {
		if (this.#destroyed) return;
		const read = this.#lifecycle.entities.read();
		if (read.kind === "pending") return;
		if (
			this.#lastGiveRecipient !== null &&
			!read.level.entities.get(this.#lastGiveRecipient)?.canReceiveGive
		)
			this.#lastGiveRecipient = null;
		const guid = this.#selected;
		if (guid === null) return;
		const entity = read.level.entities.get(guid);
		if (entity?.ownedByPlayer) return;
		if (entity === undefined) {
			if (!this.#hasVendorOffer(guid)) this.#publish(null);
			return;
		}
		// ACE drops clear ownership before publishing ground placement. Retain the
		// identity through that gap; unavailable placement is not entity removal,
		// and the renderer's previous distance cannot retire an unplaced selection.
		if (entity.scenePlacement === "unavailable") return;
		if (this.#beyondRetentionDistance(guid)) this.#publish(null);
	}

	/** Acquisition and retention share the same measured distance boundary. */
	#beyondRetentionDistance(guid: number): boolean {
		const status = this.#presentation()?.selectedEntityTrackingStatus(guid);
		return (
			status?.kind === "tracked" &&
			status.distance > OUTDOOR_LANDBLOCK_WORLD_SIZE
		);
	}

	destroy(): void {
		this.#destroyed = true;
		this.#unsubscribe();
		this.#listeners.clear();
		this.#externalListeners.clear();
	}

	#publish(guid: number | null): void {
		// Refresh even on reselection: current facts may now admit a previously ineligible target.
		const read = this.#lifecycle.entities.read();
		if (
			guid !== null &&
			read.kind === "current" &&
			read.level.entities.get(guid)?.canReceiveGive
		)
			this.#lastGiveRecipient = guid;
		if (guid === this.#selected) return;
		this.#selected = guid;
		for (const listener of this.#listeners) listener(guid);
	}
}
