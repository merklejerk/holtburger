<script lang="ts" module>
	import type { ActionBadgeIcon } from "./action-badge";
	import type { ActionCellAddress } from "./action-bar-state";

	/** Opening snapshot for creating or editing one action cell's canned chat sequence. */
	export interface ChatMacroDraft {
		/** Destination action cell updated on Save. */
		readonly target: ActionCellAddress;
		/** Distinguishes creating on an empty cell from editing an existing macro. */
		readonly mode: "create" | "edit";
		readonly name: string;
		readonly icon: ActionBadgeIcon;
		readonly lines: readonly string[];
	}
</script>

<script lang="ts">
	import ActionBadgeDropdown from "./ActionBadgeDropdown.svelte";
	import ClientHudWindow from "./ClientHudWindow.svelte";
	import { ACTION_BADGE_ICONS } from "./action-badge";
	import {
		CHAT_MACRO_MAX_LINES,
		chatMacroActionContentSchema,
		chatMacroTooltip,
		formatChatMacroLines,
		parseChatMacroLines,
		type ChatMacroActionContent,
	} from "./chat-macro";
	import type { ClientItemDrag } from "../inventory/item-drag";
	import type { ClientHudPlacement, ClientHudViewport } from "./hud-layout";
	import { CLIENT_CHAT_MACRO_EDITOR_TUNING } from "../settings/tuning";
	import {
		CHAT_TEMPLATE_EMPTY_VALUE,
		CHAT_TEMPLATE_TOKENS,
	} from "../social/chat-templates";
	import { useAppInputPolicy } from "../../lib/input/app-input-policy-context";

	interface Props {
		/** Opening draft; null hides the retained window and discards unplaced edits. */
		readonly draft: ChatMacroDraft | null;
		/** Existing gesture owner lets the badge also be dragged onto any action cell. */
		readonly owner: ClientItemDrag | null;
		/** Existing HUD viewport constrains this retained window. */
		readonly viewport: ClientHudViewport;
		/** Bind the validated macro into its target action cell and close. */
		readonly onSave: (
			target: ActionCellAddress,
			content: ChatMacroActionContent,
		) => void;
		/** Execute the current valid draft once without saving or closing. */
		readonly onTest: (content: ChatMacroActionContent) => void;
		/** Close and discard unsaved edits. */
		readonly onClose: () => void;
	}
	const { draft, owner, viewport, onSave, onTest, onClose }: Props = $props();
	const { keyboard } = useAppInputPolicy();
	let name = $state("");
	let icon = $state<ActionBadgeIcon>(ACTION_BADGE_ICONS[0]);
	let linesText = $state("");
	let helpOpen = $state(false);
	let placement = $state<ClientHudPlacement>({
		horizontal: { alignment: "center", offset: 0 },
		vertical: { alignment: "center", offset: 0 },
		preferredWidth: CLIENT_CHAT_MACRO_EDITOR_TUNING.width,
		preferredHeight: CLIENT_CHAT_MACRO_EDITOR_TUNING.height,
	});
	$effect(() => {
		if (draft === null) {
			name = "";
			linesText = "";
			helpOpen = false;
			return;
		}
		name = draft.name;
		icon = draft.icon;
		linesText = formatChatMacroLines(draft.lines);
		helpOpen = false;
	});
	const parsedLines = $derived(parseChatMacroLines(linesText));
	const content = $derived.by(() => {
		const parsed = chatMacroActionContentSchema.safeParse({
			kind: "chat-macro",
			name,
			icon,
			lines: parsedLines,
		});
		return parsed.success ? parsed.data : null;
	});
	const validationHint = $derived(
		parsedLines.length === 0
			? "Add at least one chat input line."
			: parsedLines.length > CHAT_MACRO_MAX_LINES
				? `Maximum ${CHAT_MACRO_MAX_LINES} lines (${parsedLines.length} entered).`
				: null,
	);
	function submit(event: SubmitEvent): void {
		event.preventDefault();
		if (draft === null || content === null) return;
		onSave(draft.target, content);
	}
</script>

<ClientHudWindow
	title={draft?.mode === "edit" ? "Edit chat macro" : "Create chat macro"}
	icon="chat-macro"
	{placement}
	{viewport}
	visible={draft !== null}
	{onClose}
	minWidth={CLIENT_CHAT_MACRO_EDITOR_TUNING.minimumWidth}
	minHeight={CLIENT_CHAT_MACRO_EDITOR_TUNING.minimumHeight}
	onPlacementChange={(next) => (placement = next)}
>
	<form
		class="chat-macro-editor ui-body"
		data-chat-macro-editor
		onsubmit={submit}
		use:keyboard.scope={{ nativeControls: true, keydown: () => false }}
	>
		<div class="chat-macro-body">
			<div class="chat-macro-header">
				<label class="chat-macro-field">
					<span class="ui-muted">Name</span>
					<input
						class="ui-input"
						aria-label="Chat macro name"
						placeholder="Chat macro name (optional)"
						bind:value={name}
					/>
				</label>
				<ActionBadgeDropdown
					kind="chat-macro"
					{icon}
					ariaLabel="Choose chat macro badge"
					menuLabel="Chat macro badge"
					tooltip={`Click to choose a badge. ${content === null ? "Add at least one line to save or drag." : `Drag to an action cell to bind, or click Save.\n${chatMacroTooltip(content)}`}`}
					{content}
					{owner}
					visible={draft !== null}
					onIconChange={(choice) => (icon = choice)}
					onPlaced={onClose}
				/>
			</div>
			<label class="chat-macro-lines-field">
				<span class="chat-macro-lines-label">
					<span class="ui-muted">Chat inputs (one per line)</span>
					<span class="ui-muted"
						>{parsedLines.length}/{CHAT_MACRO_MAX_LINES}</span
					>
				</span>
				<textarea
					class="ui-input chat-macro-lines"
					aria-label="Chat macro lines"
					placeholder={"*wave*\nSee you later!\n/ls"}
					bind:value={linesText}
				></textarea>
			</label>
			<details
				class="ui-disclosure ui-disclosure-section chat-macro-help"
				bind:open={helpOpen}
			>
				<summary>Templates &amp; help</summary>
				<div class="ui-disclosure-body ui-inset chat-macro-help-body">
					<dl class="ui-facts chat-macro-tokens" aria-label="Chat templates">
						{#each CHAT_TEMPLATE_TOKENS as entry (entry.token)}
							<dt><tt>{entry.token}</tt></dt>
							<dd>{entry.description}</dd>
						{/each}
					</dl>
					<ul class="chat-macro-notes ui-muted">
						<li>
							Missing targets resolve to <tt>{CHAT_TEMPLATE_EMPTY_VALUE}</tt>.
						</li>
						<li>Unprefixed lines send to Local chat.</li>
						<li>
							Start a line with a space to send literal <tt>/</tt>, <tt>@</tt>,
							or <tt>*</tt> text.
						</li>
					</ul>
				</div>
			</details>
		</div>
		<div class="chat-macro-footer">
			{#if validationHint !== null}
				<p class="chat-macro-validation" role="status">{validationHint}</p>
			{/if}
			<div class="ui-action-row chat-macro-actions">
				<button
					type="button"
					class="ui-button"
					disabled={content === null}
					onclick={() => {
						if (content !== null) onTest(content);
					}}>Test</button
				>
				<div class="chat-macro-actions-end">
					<button type="button" class="ui-button" onclick={onClose}
						>Cancel</button
					>
					<button type="submit" class="ui-button" disabled={content === null}
						>Save</button
					>
				</div>
			</div>
		</div>
	</form>
</ClientHudWindow>

<style>
	@layer components {
		.chat-macro-editor {
			height: 100%;
			box-sizing: border-box;
			display: grid;
			grid-template-rows: minmax(0, 1fr) auto;
			gap: 0.6rem;
			min-height: 0;
			min-width: 0;
		}
		.chat-macro-header {
			flex: none;
			display: flex;
			align-items: flex-end;
			gap: 0.6rem;
			min-width: 0;
		}
		.chat-macro-field {
			flex: 1 1 auto;
			min-width: 0;
			display: flex;
			flex-direction: column;
			gap: 0.25rem;
			font-size: calc(var(--ui-font-size-caption) * var(--ui-text-scale));
		}
		.chat-macro-field input {
			min-width: 0;
			width: 100%;
		}
		.chat-macro-body {
			min-height: 0;
			overflow: auto;
			display: flex;
			flex-direction: column;
			gap: 0.6rem;
		}
		.chat-macro-lines-field {
			flex: 1 0 auto;
			display: flex;
			flex-direction: column;
			gap: 0.25rem;
		}
		.chat-macro-lines-label {
			flex: none;
			display: flex;
			justify-content: space-between;
			gap: 0.5rem;
			font-size: calc(var(--ui-font-size-caption) * var(--ui-text-scale));
		}
		.chat-macro-lines {
			flex: 1 0 6.5rem;
			min-height: 6.5rem;
			width: 100%;
			box-sizing: border-box;
			resize: none;
			font-family: var(--ui-font-mono);
			line-height: 1.35;
		}
		.chat-macro-help {
			flex: none;
		}
		.chat-macro-help > summary {
			padding: 6px 0;
			font-size: calc(var(--ui-font-size-caption) * var(--ui-text-scale));
		}
		.chat-macro-help-body {
			margin-left: 0;
			display: flex;
			flex-direction: column;
			gap: 0.5rem;
			font-size: calc(var(--ui-font-size-caption) * var(--ui-text-scale));
		}
		.chat-macro-tokens {
			margin: 0;
			gap: 4px 12px;
		}
		.chat-macro-tokens dt {
			color: var(--ui-color-text);
		}
		.chat-macro-tokens dd {
			color: var(--ui-color-muted);
		}
		.chat-macro-notes {
			margin: 0;
			padding-left: 1.1rem;
			display: flex;
			flex-direction: column;
			gap: 0.2rem;
			line-height: 1.35;
		}
		.chat-macro-help tt {
			font-family: var(--ui-font-mono);
			padding: 0 0.25em;
			border: 1px solid
				color-mix(in srgb, var(--ui-color-border) 55%, transparent);
			border-radius: var(--ui-radius-control);
			background: var(--ui-color-well);
			color: var(--ui-color-text);
		}
		.chat-macro-footer {
			display: flex;
			flex-direction: column;
			gap: 0.45rem;
		}
		.chat-macro-validation {
			margin: 0;
			color: var(--ui-color-warning);
			font-size: calc(var(--ui-font-size-caption) * var(--ui-text-scale));
		}
		.chat-macro-actions {
			justify-content: space-between;
			align-items: center;
		}
		.chat-macro-actions-end {
			display: flex;
			gap: 0.5rem;
		}
	}
</style>
