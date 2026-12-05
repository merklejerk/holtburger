import {
	DEFAULT_ENTITY_TAG_LABEL,
	formatFellowshipEntityTag,
	formatFellowshipEntityUntag,
	formatFellowshipEntityUntagAll,
	normalizeEntityTagLabel,
} from "../social/entity-tag-protocol";
import type { ClientSelectedEntity } from "../world/selected-entity";

/** Parsed `/tag` or `/untag` command intent before selection/party checks. */
export type ClientTagCommand =
	| { readonly kind: "tag"; readonly label: string }
	| { readonly kind: "untag" }
	| { readonly kind: "clear" }
	| { readonly kind: "error"; readonly message: string };

/** Minimal tag store actions required by command and HUD execution. */
export interface ClientTagStoreActions {
	tagLocal(guid: number, label: string): void;
	untagLocal(guid: number): boolean;
	clearLocal(): boolean;
	has(guid: number): boolean;
	size(): number;
}

/** Shared dependencies for slash commands and Selected Entity HUD tag actions. */
export interface ClientTagExecutionContext {
	readonly readSelected: () => ClientSelectedEntity | null;
	readonly inParty: () => boolean;
	readonly tags: ClientTagStoreActions;
	readonly sendFellowshipChat: (message: string) => Promise<void>;
	/** Surface refusal feedback through the app-owned toast system. */
	readonly notify: (message: string) => void;
}

/** Parse `/tag [text]`, `/untag`, `/untag all`, and `@`-prefixed equivalents. */
export function parseClientTagCommand(text: string): ClientTagCommand | null {
	const trimmed = text.trim();
	const match = /^[/@](tag|untag)(?:\s+([\s\S]*))?$/i.exec(trimmed);
	const rawVerb = match?.[1];
	if (match === null || rawVerb === undefined) return null;
	const verb = rawVerb.toLowerCase();
	const body = (match[2] ?? "").trim();

	if (verb === "untag") {
		if (body.length === 0) return { kind: "untag" };
		if (/^all$/i.test(body)) return { kind: "clear" };
		return { kind: "error", message: "Usage: /untag or /untag all." };
	}

	if (body.length === 0)
		return { kind: "tag", label: DEFAULT_ENTITY_TAG_LABEL };
	const normalized = normalizeEntityTagLabel(body);
	if (normalized.kind === "too-long") {
		return {
			kind: "error",
			message: `Tag label must be ${normalized.maxLength} characters or fewer.`,
		};
	}
	return { kind: "tag", label: normalized.label };
}

/** Whether the selected entity has a live 3D world placement eligible for tagging. */
export function isSelectedWorldEntityTaggable(
	selected: ClientSelectedEntity | null,
): selected is ClientSelectedEntity & {
	readonly presentation: NonNullable<ClientSelectedEntity["presentation"]>;
} {
	return (
		selected !== null &&
		selected.presentation !== null &&
		selected.presentation.placement.kind === "world"
	);
}

function selectedEntityTagName(selected: ClientSelectedEntity): string {
	if (
		selected.facts?.description.kind === "known" &&
		selected.facts.description.name.trim().length > 0
	) {
		return selected.facts.description.name;
	}
	return selected.presentation?.display.name ?? "";
}

/** Tag the currently selected world entity (locally when solo, via fellowship chat when in a party). */
export async function tagSelectedEntity(
	context: ClientTagExecutionContext,
	label: string = DEFAULT_ENTITY_TAG_LABEL,
): Promise<void> {
	const selected = context.readSelected();
	if (selected === null) {
		context.notify("Select an entity to tag.");
		return;
	}
	if (!isSelectedWorldEntityTaggable(selected)) {
		context.notify("Only world entities can be tagged.");
		return;
	}
	const normalized = normalizeEntityTagLabel(label);
	if (normalized.kind === "too-long") {
		context.notify(
			`Tag label must be ${normalized.maxLength} characters or fewer.`,
		);
		return;
	}
	if (context.inParty()) {
		await context.sendFellowshipChat(
			formatFellowshipEntityTag(
				selectedEntityTagName(selected),
				selected.guid,
				normalized.label,
			),
		);
		return;
	}
	context.tags.tagLocal(selected.guid, normalized.label);
}

/** Remove the tag on the currently selected entity (locally when solo, via fellowship chat when in a party). */
export async function untagSelectedEntity(
	context: ClientTagExecutionContext,
): Promise<void> {
	const selected = context.readSelected();
	if (selected === null) {
		context.notify("Select an entity to untag.");
		return;
	}
	if (!context.tags.has(selected.guid)) {
		context.notify("Selected entity is not tagged.");
		return;
	}
	if (context.inParty()) {
		await context.sendFellowshipChat(
			formatFellowshipEntityUntag(
				selectedEntityTagName(selected),
				selected.guid,
			),
		);
		return;
	}
	context.tags.untagLocal(selected.guid);
}

/** Clear all active tags (locally when solo, via fellowship chat when in a party). */
async function clearEntityTags(
	context: ClientTagExecutionContext,
): Promise<void> {
	if (context.tags.size() === 0) {
		context.notify("No active tags to clear.");
		return;
	}
	if (context.inParty()) {
		await context.sendFellowshipChat(formatFellowshipEntityUntagAll());
		return;
	}
	context.tags.clearLocal();
}

/** Execute `/tag [text]`, `/untag`, or `/untag all`. Returns true when handled. */
export async function runClientTagCommand(
	message: string,
	context: ClientTagExecutionContext,
): Promise<boolean> {
	const parsed = parseClientTagCommand(message);
	if (parsed === null) return false;
	switch (parsed.kind) {
		case "error":
			context.notify(parsed.message);
			return true;
		case "tag":
			await tagSelectedEntity(context, parsed.label);
			return true;
		case "untag":
			await untagSelectedEntity(context);
			return true;
		case "clear":
			await clearEntityTags(context);
			return true;
	}
}
