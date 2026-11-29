import type { ClientEntityRead } from "../world/entity-mirror";
import { formatChatEntityMention } from "./chat-entity-links";

/** Substituted when a chat template entity token has no live target at execution time. */
export const CHAT_TEMPLATE_EMPTY_VALUE = "<none>";

/** Shared token reference for the chat macro editor and `/help`. */
export const CHAT_TEMPLATE_TOKENS = [
	{ token: "%s", description: "Selected entity" },
	{ token: "%c", description: "Active combat target" },
	{ token: "%m", description: "Your character" },
	{ token: "%%", description: "Literal %" },
] as const;

/** Resolved entity reference captured immediately before executing one chat line. */
export interface ChatTemplateEntity {
	readonly guid: number;
	/** Known display name, or null when entity description facts are still pending. */
	readonly name: string | null;
}

/** Live execution-time targets available to chat template substitution. */
export interface ChatTemplateContext {
	readonly selected: ChatTemplateEntity | null;
	readonly combatTarget: ChatTemplateEntity | null;
	readonly self: ChatTemplateEntity | null;
}

/** Resolve a live entity GUID against current world facts, preserving an optional session fallback name. */
export function resolveChatTemplateEntity(
	guid: number | null,
	entities: ClientEntityRead,
	fallbackName: string | null = null,
): ChatTemplateEntity | null {
	if (guid === null || guid >>> 0 === 0) return null;
	const facts =
		entities.kind === "current" ? entities.level.entities.get(guid) : undefined;
	const knownName =
		facts?.description.kind === "known" &&
		facts.description.name.trim().length > 0
			? facts.description.name
			: null;
	const fallback =
		fallbackName !== null && fallbackName.trim().length > 0
			? fallbackName
			: null;
	return { guid: guid >>> 0, name: knownName ?? fallback };
}

function formatTemplateEntity(entity: ChatTemplateEntity | null): string {
	return entity === null
		? CHAT_TEMPLATE_EMPTY_VALUE
		: formatChatEntityMention(entity.name ?? "", entity.guid);
}

function isTokenContinuation(character: string | undefined): boolean {
	return character !== undefined && /[A-Za-z0-9_]/.test(character);
}

/**
 * Expand `%s`, `%c`, `%m`, and `%%` in one left-to-right pass without re-scanning replacements.
 * Lone `%` characters, unrecognized tokens, and mid-word sequences such as `50%crit` remain literal.
 */
export function expandChatTemplates(
	text: string,
	context: ChatTemplateContext,
): string {
	if (!text.includes("%")) return text;
	let result = "";
	for (let index = 0; index < text.length;) {
		const current = text[index];
		if (current !== "%") {
			result += current;
			index += 1;
			continue;
		}
		const next = text[index + 1];
		if (next === "%") {
			result += "%";
			index += 2;
			continue;
		}
		if (
			(next === "s" || next === "c" || next === "m") &&
			!isTokenContinuation(text[index + 2])
		) {
			const entity =
				next === "s"
					? context.selected
					: next === "c"
						? context.combatTarget
						: context.self;
			result += formatTemplateEntity(entity);
			index += 2;
			continue;
		}
		result += "%";
		index += 1;
	}
	return result;
}
