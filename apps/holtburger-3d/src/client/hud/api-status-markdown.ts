/**
 * Safe text-only basic Markdown parser for the persistent Live API status HUD panel.
 * Supports bold (`**text**`), italic (`*text*`), underline (`__text__`), strikethrough (`~~text~~`),
 * bullet lists (`- ` / `* `), task checkboxes (`- [ ] ` / `- [x] `), and numbered lists (`1. `).
 * Never produces raw HTML.
 */

export interface ApiStatusTextRun {
	readonly text: string;
	readonly bold: boolean;
	readonly italic: boolean;
	readonly underline: boolean;
	readonly strikethrough: boolean;
}

interface ApiStatusBulletItem {
	/** `null` for plain bullets; `false` for unchecked `[ ]`; `true` for checked `[x]`/`[X]`. */
	readonly checked: boolean | null;
	readonly runs: readonly ApiStatusTextRun[];
}

export type ApiStatusBlock =
	| {
			readonly kind: "paragraph";
			/** Preserves explicit single line breaks within a paragraph for compact HUD readouts. */
			readonly lines: readonly (readonly ApiStatusTextRun[])[];
	  }
	| {
			readonly kind: "bullet-list";
			readonly items: readonly ApiStatusBulletItem[];
	  }
	| {
			readonly kind: "ordered-list";
			readonly start: number;
			readonly items: readonly (readonly ApiStatusTextRun[])[];
	  };

interface InlineStyle {
	readonly bold: boolean;
	readonly italic: boolean;
	readonly underline: boolean;
	readonly strikethrough: boolean;
}

type InlineDelimiter = "***" | "**" | "__" | "~~" | "*";

interface InlineDelimiterRule {
	readonly marker: InlineDelimiter;
	readonly canOpen: (style: InlineStyle) => boolean;
	readonly apply: (style: InlineStyle) => InlineStyle;
}

const PLAIN_STYLE: InlineStyle = {
	bold: false,
	italic: false,
	underline: false,
	strikethrough: false,
};

/** Ordered longest-first so `***` is matched before `**`, and `**` before `*`. */
const INLINE_DELIMITERS: readonly InlineDelimiterRule[] = [
	{
		marker: "***",
		canOpen: (s) => !s.bold && !s.italic,
		apply: (s) => ({ ...s, bold: true, italic: true }),
	},
	{
		marker: "**",
		canOpen: (s) => !s.bold,
		apply: (s) => ({ ...s, bold: true }),
	},
	{
		marker: "__",
		canOpen: (s) => !s.underline,
		apply: (s) => ({ ...s, underline: true }),
	},
	{
		marker: "~~",
		canOpen: (s) => !s.strikethrough,
		apply: (s) => ({ ...s, strikethrough: true }),
	},
	{
		marker: "*",
		canOpen: (s) => !s.italic,
		apply: (s) => ({ ...s, italic: true }),
	},
];

const BULLET_LINE_RE = /^\s*[-*]\s+(.*)$/;
const TASK_CHECKBOX_RE = /^\[([ xX])\]\s+(.*)$/;
const ORDERED_LINE_RE = /^\s*(\d+)\.\s+(.*)$/;

function stylesEqual(a: InlineStyle, b: InlineStyle): boolean {
	return (
		a.bold === b.bold &&
		a.italic === b.italic &&
		a.underline === b.underline &&
		a.strikethrough === b.strikethrough
	);
}

function appendRun(
	runs: ApiStatusTextRun[],
	text: string,
	style: InlineStyle,
): void {
	if (text.length === 0) return;
	const previous = runs[runs.length - 1];
	if (previous !== undefined && stylesEqual(previous, style)) {
		runs[runs.length - 1] = { ...previous, text: previous.text + text };
		return;
	}
	runs.push({ text, ...style });
}

/**
 * Finds the matching closing delimiter starting at `fromIndex`, honoring backslash escapes.
 * For single `*`, skips double `**` so bold boundaries are not misread as italic closers.
 */
function findClosingDelimiter(
	source: string,
	fromIndex: number,
	delimiter: InlineDelimiter,
): number {
	for (let i = fromIndex; i < source.length; i += 1) {
		if (source[i] === "\\" && i + 1 < source.length) {
			i += 1;
			continue;
		}
		if (delimiter === "*") {
			if (source[i] === "*") {
				if (source[i + 1] === "*") {
					// Skip `**` unless followed by a third `*` (e.g. `***bold italic***`).
					if (source[i + 2] === "*") return i;
					i += 1;
					continue;
				}
				return i;
			}
		} else if (source.startsWith(delimiter, i)) {
			return i;
		}
	}
	return -1;
}

function parseInlineInto(
	source: string,
	style: InlineStyle,
	out: ApiStatusTextRun[],
): void {
	let plainStart = 0;
	let i = 0;

	const flushPlain = (end: number): void => {
		if (end > plainStart) {
			appendRun(out, source.slice(plainStart, end), style);
		}
	};

	while (i < source.length) {
		if (source[i] === "\\" && i + 1 < source.length) {
			const next = source[i + 1];
			if (next === "*" || next === "_" || next === "~" || next === "\\") {
				flushPlain(i);
				appendRun(out, next, style);
				i += 2;
				plainStart = i;
				continue;
			}
		}

		let matched = false;
		for (const rule of INLINE_DELIMITERS) {
			const len = rule.marker.length;
			if (
				!rule.canOpen(style) ||
				!source.startsWith(rule.marker, i) ||
				(rule.marker === "*" && source[i + 1] === "*")
			) {
				continue;
			}
			const close = findClosingDelimiter(source, i + len, rule.marker);
			if (close > i + len) {
				flushPlain(i);
				parseInlineInto(source.slice(i + len, close), rule.apply(style), out);
				i = close + len;
				plainStart = i;
				matched = true;
				break;
			}
		}
		if (!matched) i += 1;
	}

	flushPlain(source.length);
}

/** Parses inline bold, italic, underline, and strikethrough styling from a single line of text. */
export function parseApiStatusInline(
	source: string,
): readonly ApiStatusTextRun[] {
	const runs: ApiStatusTextRun[] = [];
	parseInlineInto(source, PLAIN_STYLE, runs);
	return runs;
}

function parseBulletItem(rawBody: string): ApiStatusBulletItem {
	const taskMatch = TASK_CHECKBOX_RE.exec(rawBody);
	if (taskMatch !== null) {
		return {
			checked: taskMatch[1]!.toLowerCase() === "x",
			runs: parseApiStatusInline(taskMatch[2]!),
		};
	}
	return {
		checked: null,
		runs: parseApiStatusInline(rawBody),
	};
}

/** Parses a basic Markdown string into structured paragraph, bullet/checkbox, and numbered list blocks. */
export function parseApiStatusMarkdown(
	source: string,
): readonly ApiStatusBlock[] {
	const rawLines = source.replace(/\r\n?/g, "\n").split("\n");
	const blocks: ApiStatusBlock[] = [];
	let index = 0;

	while (index < rawLines.length) {
		const line = rawLines[index]!;
		if (line.trim().length === 0) {
			index += 1;
			continue;
		}

		const bulletMatch = BULLET_LINE_RE.exec(line);
		if (bulletMatch !== null) {
			const items: ApiStatusBulletItem[] = [];
			while (index < rawLines.length) {
				const nextMatch = BULLET_LINE_RE.exec(rawLines[index]!);
				if (nextMatch === null) break;
				items.push(parseBulletItem(nextMatch[1]!));
				index += 1;
			}
			blocks.push({ kind: "bullet-list", items });
			continue;
		}

		const orderedMatch = ORDERED_LINE_RE.exec(line);
		if (orderedMatch !== null) {
			const start = Math.max(1, Number.parseInt(orderedMatch[1]!, 10));
			const items: (readonly ApiStatusTextRun[])[] = [];
			while (index < rawLines.length) {
				const nextMatch = ORDERED_LINE_RE.exec(rawLines[index]!);
				if (nextMatch === null) break;
				items.push(parseApiStatusInline(nextMatch[2]!));
				index += 1;
			}
			blocks.push({ kind: "ordered-list", start, items });
			continue;
		}

		const lines: (readonly ApiStatusTextRun[])[] = [];
		while (index < rawLines.length) {
			const candidate = rawLines[index]!;
			if (
				candidate.trim().length === 0 ||
				BULLET_LINE_RE.test(candidate) ||
				ORDERED_LINE_RE.test(candidate)
			) {
				break;
			}
			lines.push(parseApiStatusInline(candidate));
			index += 1;
		}
		blocks.push({ kind: "paragraph", lines });
	}

	return blocks;
}
