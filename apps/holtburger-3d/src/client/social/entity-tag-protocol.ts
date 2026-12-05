import {
	formatChatEntityMention,
	parseSingleChatEntityMention,
} from "./chat-entity-links";

/** Default floating crest text when `/tag` is invoked without custom text. */
export const DEFAULT_ENTITY_TAG_LABEL = "!";

/** Upper bound on custom tag text length to keep chat readable and nameplate rasters bounded. */
export const MAX_ENTITY_TAG_LABEL_LENGTH = 32;

/** Parsed h3d entity-tag directive received over fellowship chat. */
export type EntityTagWireEvent =
	| { readonly kind: "tag"; readonly guid: number; readonly label: string }
	| { readonly kind: "untag"; readonly guid: number }
	| { readonly kind: "clear" };

/** Result of validating user-authored tag text before local application or wire encoding. */
export type NormalizedEntityTagLabel =
	| { readonly kind: "ok"; readonly label: string }
	| { readonly kind: "too-long"; readonly maxLength: number };

const DEFAULT_TAG_PREFIX = /^\[Tag\]\s+([\s\S]+)$/;
const LABELED_TAG_PREFIX = /^\[Tag:\s*([^\]\r\n]+)\]\s+([\s\S]+)$/;
const UNTAG_PREFIX = /^\[Untag\]\s+([\s\S]+)$/;
const UNTAG_ALL_PATTERN = /^\[Untag all\]$/i;

/** Sanitize user input into a single-line tag label without bracket delimiters. */
function cleanTagLabelText(raw: string): string {
	return raw
		.replace(/[[\]\r\n]+/g, " ")
		.replace(/\s+/g, " ")
		.trim();
}

/** Normalize and validate user-authored tag text; blank text defaults to `!`. */
export function normalizeEntityTagLabel(raw: string): NormalizedEntityTagLabel {
	const cleaned = cleanTagLabelText(raw);
	if (cleaned.length === 0)
		return { kind: "ok", label: DEFAULT_ENTITY_TAG_LABEL };
	if ([...cleaned].length > MAX_ENTITY_TAG_LABEL_LENGTH)
		return { kind: "too-long", maxLength: MAX_ENTITY_TAG_LABEL_LENGTH };
	return { kind: "ok", label: cleaned };
}

/** Clamp parsed wire labels defensively so crafted chat lines cannot oversize nameplate rasters. */
function clampWireTagLabel(raw: string): string {
	const cleaned = cleanTagLabelText(raw);
	if (cleaned.length === 0) return DEFAULT_ENTITY_TAG_LABEL;
	const chars = [...cleaned];
	return chars.length > MAX_ENTITY_TAG_LABEL_LENGTH
		? chars.slice(0, MAX_ENTITY_TAG_LABEL_LENGTH).join("").trimEnd() ||
				DEFAULT_ENTITY_TAG_LABEL
		: cleaned;
}

/** Format a fellowship chat tag message using the existing clickable `[Name](0xHEX)` link syntax. */
export function formatFellowshipEntityTag(
	name: string,
	guid: number,
	label: string,
): string {
	const normalized = normalizeEntityTagLabel(label);
	if (normalized.kind === "too-long")
		throw new Error(`Tag label exceeds ${normalized.maxLength} characters.`);
	const mention = formatChatEntityMention(name, guid);
	return normalized.label === DEFAULT_ENTITY_TAG_LABEL
		? `[Tag] ${mention}`
		: `[Tag: ${normalized.label}] ${mention}`;
}

/** Format a fellowship chat message removing a single entity's tag. */
export function formatFellowshipEntityUntag(
	name: string,
	guid: number,
): string {
	return `[Untag] ${formatChatEntityMention(name, guid)}`;
}

/** Format a fellowship chat message clearing all active tags. */
export function formatFellowshipEntityUntagAll(): string {
	return "[Untag all]";
}

/** Parse an incoming fellowship chat message for an h3d entity tag directive. */
export function parseFellowshipEntityTagMessage(
	text: string,
): EntityTagWireEvent | null {
	const trimmed = text.trim();
	if (UNTAG_ALL_PATTERN.test(trimmed)) return { kind: "clear" };

	const defaultMatch = DEFAULT_TAG_PREFIX.exec(trimmed);
	if (defaultMatch?.[1] !== undefined) {
		const mention = parseSingleChatEntityMention(defaultMatch[1]);
		return mention === null
			? null
			: { kind: "tag", guid: mention.guid, label: DEFAULT_ENTITY_TAG_LABEL };
	}

	const labeledMatch = LABELED_TAG_PREFIX.exec(trimmed);
	if (labeledMatch?.[1] !== undefined && labeledMatch[2] !== undefined) {
		const mention = parseSingleChatEntityMention(labeledMatch[2]);
		return mention === null
			? null
			: {
					kind: "tag",
					guid: mention.guid,
					label: clampWireTagLabel(labeledMatch[1]),
				};
	}

	const untagMatch = UNTAG_PREFIX.exec(trimmed);
	if (untagMatch?.[1] !== undefined) {
		const mention = parseSingleChatEntityMention(untagMatch[1]);
		return mention === null ? null : { kind: "untag", guid: mention.guid };
	}

	return null;
}
