import { z } from "zod";
import type {
	PluginChatFilterLine,
	PluginChatFilterVerdict,
} from "../../src/app/plugins/plugin-ipc-contract.js";

const MAX_API_CHAT_RULES = 64;
const MAX_TIER2_BATCH_SIZE = 64;
const MAX_MODIFIED_MESSAGE_CHARS = 2_000;

const hudChatRuleActionSchema = z.discriminatedUnion("kind", [
	z.object({ kind: z.literal("eat") }).strict(),
	z
		.object({
			kind: z.literal("style"),
			prefix: z.string().min(1).max(32),
		})
		.strict(),
]);

const hudChatRuleMatchSchema = z.discriminatedUnion("kind", [
	z
		.object({
			kind: z.literal("line"),
			pattern: z.string().min(1).max(512),
		})
		.strict(),
	z
		.object({
			kind: z.literal("block"),
			startPattern: z.string().min(1).max(512),
			endPattern: z.string().min(1).max(512).nullable().optional(),
			idleTimeoutMs: z.number().int().min(100).max(30_000),
			maxLines: z.number().int().min(1).max(2_000).nullable().optional(),
		})
		.strict(),
]);

const hudChatRuleSpecSchema = z
	.object({
		id: z.string().min(1),
		namespace: z.string().nullable().optional(),
		channels: z.array(z.string()).default([]),
		match: hudChatRuleMatchSchema,
		action: hudChatRuleActionSchema,
		ttlMs: z.number().int().min(250).max(3_600_000).nullable().optional(),
	})
	.strict();

const chatRulesEventSchema = z.discriminatedUnion("kind", [
	z
		.object({
			kind: z.literal("upsert"),
			rules: z.array(hudChatRuleSpecSchema),
		})
		.strict(),
	z
		.object({
			kind: z.literal("clear"),
			namespace: z.string().nullable().optional(),
		})
		.strict(),
]);

type HudChatRuleSpec = z.infer<typeof hudChatRuleSpecSchema>;

/** Narrow Tier-2 filter runner implemented by `PluginManager`. */
export interface Tier2ChatFilterRunner {
	hasActiveChatFilters(channel?: string, kind?: string): boolean;
	filterChatLines(
		lines: readonly PluginChatFilterLine[],
	): Promise<PluginChatFilterVerdict[]>;
}

/** Decision returned for one inbound `client-chat-message` sidecar event. */
export interface ChatFilterDecision {
	readonly forward: boolean;
	readonly payload?: unknown;
}

interface CompiledLineMatcher {
	readonly kind: "line";
	readonly regex: RegExp;
}

interface CompiledBlockMatcher {
	readonly kind: "block";
	readonly startRegex: RegExp;
	readonly endRegex: RegExp | null;
	readonly idleTimeoutMs: number;
	readonly maxLines: number | null;
	active: boolean;
	lastMatchedAtMs: number;
	lineCount: number;
}

interface CompiledChatRule {
	readonly key: string;
	readonly namespace: string | null;
	readonly channels: ReadonlySet<string>;
	readonly matcher: CompiledLineMatcher | CompiledBlockMatcher;
	readonly action: HudChatRuleSpec["action"];
	readonly expiresAtMs: number | null;
}

interface ExtractedChatMessage {
	readonly channel: string;
	readonly sender: string | null;
	readonly text: string;
	readonly wire: Record<string, unknown>;
}

interface PendingQueueEntry {
	readonly line: PluginChatFilterLine;
	readonly wire: Record<string, unknown>;
	readonly needsTier2: boolean;
	readonly resolve: (decision: ChatFilterDecision) => void;
}

function ruleKey(namespace: string | null, id: string): string {
	return `${namespace ?? ""}\u0000${id}`;
}

function extractChatMessage(payload: unknown): ExtractedChatMessage | null {
	if (
		typeof payload !== "object" ||
		payload === null ||
		Array.isArray(payload)
	) {
		return null;
	}
	const wire = payload as Record<string, unknown>;
	if (typeof wire.kind !== "string" || typeof wire.message !== "string") {
		return null;
	}
	const sender = typeof wire.sender === "string" ? wire.sender : null;
	let channel = wire.kind.toLowerCase();
	if (wire.kind === "speech" || wire.kind === "server") {
		if (typeof wire.category === "string" && wire.category.length > 0) {
			channel = wire.category.toLowerCase();
		}
	} else if (wire.kind === "channel") {
		if (typeof wire.channel === "string" && wire.channel.length > 0) {
			channel = wire.channel.toLowerCase();
		}
	}
	return {
		channel,
		sender,
		text: wire.message,
		wire,
	};
}

function applyPrefix(text: string, prefix: string | undefined): string {
	if (prefix === undefined || prefix.length === 0) return text;
	const combined = `${prefix} ${text}`;
	return combined.length > MAX_MODIFIED_MESSAGE_CHARS
		? combined.slice(0, MAX_MODIFIED_MESSAGE_CHARS)
		: combined;
}

function rewriteWireMessage(
	wire: Record<string, unknown>,
	nextMessage: string,
): Record<string, unknown> {
	if (wire.message === nextMessage) return wire;
	const bounded =
		nextMessage.length > MAX_MODIFIED_MESSAGE_CHARS
			? nextMessage.slice(0, MAX_MODIFIED_MESSAGE_CHARS)
			: nextMessage;
	return { ...wire, message: bounded };
}

function compileRule(
	spec: HudChatRuleSpec,
	nowMs: number,
): CompiledChatRule | null {
	const namespace = spec.namespace ?? null;
	const channels = new Set(
		spec.channels
			.map((channel) => channel.trim().toLowerCase())
			.filter(Boolean),
	);
	const expiresAtMs =
		spec.ttlMs !== undefined && spec.ttlMs !== null ? nowMs + spec.ttlMs : null;
	try {
		if (spec.match.kind === "line") {
			return {
				key: ruleKey(namespace, spec.id),
				namespace,
				channels,
				matcher: {
					kind: "line",
					regex: new RegExp(spec.match.pattern),
				},
				action: spec.action,
				expiresAtMs,
			};
		}
		return {
			key: ruleKey(namespace, spec.id),
			namespace,
			channels,
			matcher: {
				kind: "block",
				startRegex: new RegExp(spec.match.startPattern),
				endRegex:
					spec.match.endPattern !== undefined && spec.match.endPattern !== null
						? new RegExp(spec.match.endPattern)
						: null,
				idleTimeoutMs: spec.match.idleTimeoutMs,
				maxLines: spec.match.maxLines ?? null,
				active: false,
				lastMatchedAtMs: 0,
				lineCount: 0,
			},
			action: spec.action,
			expiresAtMs,
		};
	} catch (error) {
		console.warn(
			`Ignoring invalid declarative chat rule '${spec.id}':`,
			error instanceof Error ? error.message : String(error),
		);
		return null;
	}
}

/**
 * Unified Electron Main chat presentation filter broker.
 *
 * Evaluates Tier-1 declarative rules (`line` and `block` regex rules pushed from `LiveApiEngine`)
 * synchronously, then batches eligible lines through Tier-2 plugin Worker filters via a strict
 * FIFO queue that preserves burst arrival order without ever mutating `LiveApiEngine` events.
 */
export class ChatFilterBroker {
	readonly #tier2: Tier2ChatFilterRunner;
	readonly #now: () => number;
	#rules: CompiledChatRule[] = [];
	readonly #queue: PendingQueueEntry[] = [];
	#flushScheduled = false;
	#draining = false;

	constructor(
		tier2: Tier2ChatFilterRunner,
		options?: { readonly now?: () => number },
	) {
		this.#tier2 = tier2;
		this.#now = options?.now ?? (() => Date.now());
	}

	/** Applies a `client-api-chat-rules` sidecar event (`upsert` or `clear`). */
	handleRulesEvent(payload: unknown): void {
		const parsed = chatRulesEventSchema.safeParse(payload);
		if (!parsed.success) {
			console.warn("Ignoring malformed client-api-chat-rules payload.");
			return;
		}
		const event = parsed.data;
		const nowMs = this.#now();
		this.#pruneExpired(nowMs);

		if (event.kind === "clear") {
			const ns = event.namespace ?? null;
			if (ns === null) {
				this.#rules = [];
			} else {
				this.#rules = this.#rules.filter((rule) => rule.namespace !== ns);
			}
			return;
		}

		for (const spec of event.rules) {
			const compiled = compileRule(spec, nowMs);
			if (compiled === null) continue;
			this.#rules = this.#rules.filter((rule) => rule.key !== compiled.key);
			this.#rules.push(compiled);
		}
		if (this.#rules.length > MAX_API_CHAT_RULES) {
			this.#rules = this.#rules.slice(this.#rules.length - MAX_API_CHAT_RULES);
		}
	}

	/** Clears all active declarative rules and drops any pending queued chat lines (session/character teardown). */
	clear(): void {
		this.#rules = [];
		for (const pending of this.#queue.splice(0)) {
			pending.resolve({ forward: false });
		}
	}

	/** Returns the count of currently non-expired Tier-1 rules (for diagnostics/tests). */
	activeRuleCount(): number {
		this.#pruneExpired(this.#now());
		return this.#rules.length;
	}

	/**
	 * Evaluates one inbound `client-chat-message` payload.
	 *
	 * Returns synchronously when no Tier-2 filter is active and no prior Tier-2 batch is in
	 * flight; otherwise returns a Promise that resolves in strict FIFO arrival order.
	 */
	processChatMessage(
		payload: unknown,
	): ChatFilterDecision | Promise<ChatFilterDecision> {
		const extracted = extractChatMessage(payload);
		if (extracted === null) {
			return { forward: true, payload };
		}

		const nowMs = this.#now();
		const tier1 = this.#evaluateTier1(extracted, nowMs);
		if (!tier1.forward) {
			return { forward: false };
		}

		const nextWire = rewriteWireMessage(extracted.wire, tier1.text);
		const kindLower =
			typeof extracted.wire.kind === "string"
				? extracted.wire.kind.toLowerCase()
				: undefined;
		const needsTier2 = this.#tier2.hasActiveChatFilters(
			extracted.channel,
			kindLower,
		);
		if (!needsTier2 && !this.#draining && this.#queue.length === 0) {
			return { forward: true, payload: nextWire };
		}

		return new Promise<ChatFilterDecision>((resolve) => {
			this.#queue.push({
				line: {
					channel: extracted.channel,
					...(kindLower !== undefined ? { kind: kindLower } : {}),
					text: tier1.text,
					sender: extracted.sender,
				},
				wire: nextWire,
				needsTier2,
				resolve,
			});
			this.#scheduleFlush();
		});
	}

	#pruneExpired(nowMs: number): void {
		if (this.#rules.length === 0) return;
		this.#rules = this.#rules.filter(
			(rule) => rule.expiresAtMs === null || rule.expiresAtMs > nowMs,
		);
	}

	#evaluateTier1(
		extracted: ExtractedChatMessage,
		nowMs: number,
	): { readonly forward: boolean; readonly text: string } {
		this.#pruneExpired(nowMs);
		let text = extracted.text;
		if (this.#rules.length === 0) {
			return { forward: true, text };
		}

		const channelLower = extracted.channel.toLowerCase();
		const kindLower =
			typeof extracted.wire.kind === "string"
				? extracted.wire.kind.toLowerCase()
				: channelLower;

		for (const rule of this.#rules) {
			if (
				rule.channels.size > 0 &&
				!rule.channels.has(channelLower) &&
				!rule.channels.has(kindLower)
			) {
				continue;
			}
			const matched = this.#matchRule(rule.matcher, text, nowMs);
			if (!matched) continue;
			if (rule.action.kind === "eat") {
				return { forward: false, text };
			}
			text = applyPrefix(text, rule.action.prefix);
		}
		return { forward: true, text };
	}

	#matchRule(
		matcher: CompiledLineMatcher | CompiledBlockMatcher,
		text: string,
		nowMs: number,
	): boolean {
		if (matcher.kind === "line") {
			return matcher.regex.test(text);
		}
		if (
			matcher.active &&
			nowMs - matcher.lastMatchedAtMs > matcher.idleTimeoutMs
		) {
			matcher.active = false;
			matcher.lineCount = 0;
		}
		if (matcher.active) {
			matcher.lineCount += 1;
			matcher.lastMatchedAtMs = nowMs;
			const reachedEnd =
				(matcher.endRegex !== null && matcher.endRegex.test(text)) ||
				(matcher.maxLines !== null && matcher.lineCount >= matcher.maxLines);
			if (reachedEnd) {
				matcher.active = false;
				matcher.lineCount = 0;
			}
			return true;
		}
		if (matcher.startRegex.test(text)) {
			matcher.active = true;
			matcher.lineCount = 1;
			matcher.lastMatchedAtMs = nowMs;
			const immediateEnd =
				(matcher.endRegex !== null && matcher.endRegex.test(text)) ||
				(matcher.maxLines !== null && matcher.maxLines <= 1);
			if (immediateEnd) {
				matcher.active = false;
				matcher.lineCount = 0;
			}
			return true;
		}
		return false;
	}

	#scheduleFlush(): void {
		if (this.#flushScheduled || this.#draining) return;
		this.#flushScheduled = true;
		queueMicrotask(() => {
			this.#flushScheduled = false;
			void this.#drainQueue();
		});
	}

	async #drainQueue(): Promise<void> {
		if (this.#draining) return;
		this.#draining = true;
		try {
			while (this.#queue.length > 0) {
				// Deliver any leading entries that don't require Tier-2 immediately in FIFO order.
				while (this.#queue.length > 0 && !this.#queue[0].needsTier2) {
					const head = this.#queue.shift();
					if (head !== undefined) {
						head.resolve({ forward: true, payload: head.wire });
					}
				}
				if (this.#queue.length === 0) break;

				// Coalesce contiguous Tier-2 entries into one bounded batch.
				const batch: PendingQueueEntry[] = [];
				while (
					this.#queue.length > 0 &&
					this.#queue[0].needsTier2 &&
					batch.length < MAX_TIER2_BATCH_SIZE
				) {
					const next = this.#queue.shift();
					if (next !== undefined) batch.push(next);
				}

				let verdicts: PluginChatFilterVerdict[];
				try {
					verdicts = await this.#tier2.filterChatLines(
						batch.map((entry) => entry.line),
					);
				} catch (error) {
					console.error(
						"Tier-2 chat filter batch failed (failing open):",
						error,
					);
					verdicts = batch.map(() => ({ action: "pass" }));
				}

				for (let i = 0; i < batch.length; i += 1) {
					const entry = batch[i];
					const verdict = verdicts[i];
					if (verdict === undefined || verdict.action === "pass") {
						entry.resolve({ forward: true, payload: entry.wire });
						continue;
					}
					if (verdict.action === "eat") {
						entry.resolve({ forward: false });
						continue;
					}
					let nextText = verdict.text ?? entry.line.text;
					nextText = applyPrefix(nextText, verdict.prefix);
					entry.resolve({
						forward: true,
						payload: rewriteWireMessage(entry.wire, nextText),
					});
				}
			}
		} finally {
			this.#draining = false;
			if (this.#queue.length > 0) {
				this.#scheduleFlush();
			}
		}
	}
}
