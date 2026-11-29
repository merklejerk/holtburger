import { z } from "zod";
import { ACTION_BADGE_ICONS, actionBadgeIconSchema } from "./action-badge.js";

/** Hard persistence bound on lines per chat macro action cell. */
export const CHAT_MACRO_MAX_LINES = 20;

const CHAT_MACRO_TOOLTIP_MAX_LINES = 6;
const CHAT_MACRO_TOOLTIP_LINE_MAX_CHARS = 80;

/** Inline character action-cell content storing ordered raw chat inputs. */
export const chatMacroActionContentSchema = z
	.object({
		/** Discriminates canned chat sequences from item and loadout actions. */
		kind: z.literal("chat-macro"),
		/** Optional custom label; blank names display the standard Chat macro label. */
		name: z.string().trim(),
		/** Selected emoji badge; defaults to the initial palette choice. */
		icon: actionBadgeIconSchema.default(ACTION_BADGE_ICONS[0]),
		/** Ordered raw chat inputs; leading spaces are preserved for literal-escape semantics. */
		lines: z
			.array(
				z.string().refine((line) => line.trim().length > 0, {
					message: "Chat macro lines must contain visible text",
				}),
			)
			.min(1)
			.max(CHAT_MACRO_MAX_LINES)
			.readonly(),
	})
	.strict()
	.readonly();
export type ChatMacroActionContent = z.infer<
	typeof chatMacroActionContentSchema
>;

/** Split multiline editor text into executable non-blank lines while preserving leading spaces. */
export function parseChatMacroLines(text: string): readonly string[] {
	return text.split(/\r?\n/).filter((line) => line.trim().length > 0);
}

/** Join stored chat macro lines back into multiline editor text. */
export function formatChatMacroLines(lines: readonly string[]): string {
	return lines.join("\n");
}

/** Naming is optional; the standard label is shared by cells, tooltips, and menus. */
export function chatMacroLabel(content: ChatMacroActionContent): string {
	return content.name.length === 0 ? "Chat macro" : content.name;
}

function previewLine(line: string): string {
	return line.length <= CHAT_MACRO_TOOLTIP_LINE_MAX_CHARS
		? line
		: `${line.slice(0, CHAT_MACRO_TOOLTIP_LINE_MAX_CHARS - 1)}…`;
}

/** Readable action-cell tooltip listing the macro heading and a bounded preview of its lines. */
export function chatMacroTooltip(content: ChatMacroActionContent): string {
	const visible = content.lines
		.slice(0, CHAT_MACRO_TOOLTIP_MAX_LINES)
		.map(previewLine);
	const hidden = content.lines.length - visible.length;
	return [
		content.name.length === 0 ? "Chat macro" : `Chat macro "${content.name}"`,
		...visible,
		...(hidden > 0
			? [`… (+${hidden} more ${hidden === 1 ? "line" : "lines"})`]
			: []),
	].join("\n");
}
