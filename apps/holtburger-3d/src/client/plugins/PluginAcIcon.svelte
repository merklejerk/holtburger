<script module lang="ts">
	import { CLIENT_TUNING } from "../settings/tuning";

	/** Shared revision ticker so N loading AC icons share a single bounded display interval. */
	const iconPollSubscribers = new Set<() => void>();
	let iconPollTimer: number | null = null;

	function subscribeIconPoll(cb: () => void): () => void {
		iconPollSubscribers.add(cb);
		if (iconPollTimer === null) {
			iconPollTimer = window.setInterval(() => {
				for (const listener of Array.from(iconPollSubscribers)) {
					listener();
				}
			}, CLIENT_TUNING.inventory.displayIntervalMs);
		}
		return () => {
			iconPollSubscribers.delete(cb);
			if (iconPollSubscribers.size === 0 && iconPollTimer !== null) {
				window.clearInterval(iconPollTimer);
				iconPollTimer = null;
			}
		};
	}
</script>

<script lang="ts">
	import { tick } from "svelte";
	import type { ClientSpellServices } from "../magic/spells";
	import UiIcon from "../widgets/UiIcon.svelte";
	import type {
		UiIconDisplay,
		UiIconRepository,
	} from "../widgets/ui-icon-repository";
	import type { UiIconSpec } from "../widgets/ui-icon-source";

	interface Props {
		readonly icons: UiIconRepository | null;
		readonly spells?: ClientSpellServices | null;
		readonly spellId?: number;
		readonly iconId?: number;
		readonly itemType?: number;
		readonly underlayId?: number;
		readonly overlayId?: number;
		readonly uiEffects?: number;
		readonly size?: number;
		readonly title?: string;
	}

	const {
		icons,
		spells = null,
		spellId,
		iconId,
		itemType,
		underlayId,
		overlayId,
		uiEffects,
		size = 24,
		title,
	}: Props = $props();

	let display = $state.raw<UiIconDisplay | undefined>(undefined);

	function failedIcon(detail: string): UiIconDisplay {
		return {
			kind: "failed",
			issues: [{ code: "preparation", detail }],
		};
	}

	$effect(() => {
		const repo = icons ?? spells?.icons ?? null;
		if (repo === null) {
			display = failedIcon("Icon repository unavailable");
			return;
		}

		let cancelled = false;
		let owner: ReturnType<UiIconRepository["createOwner"]> | null = null;
		let unsubPoll: (() => void) | null = null;

		const retainSpec = (spec: UiIconSpec): void => {
			if (cancelled) return;
			owner = repo.createOwner("display");
			const key = repo.retain(owner, spec);
			let lastRevision = -1;
			const sync = (): UiIconDisplay | null => {
				if (cancelled) return null;
				if (repo.revision === lastRevision) return null;
				lastRevision = repo.revision;
				const next = repo.read(key);
				display = next;
				return next;
			};
			const initial = sync();
			if (initial === null || initial.kind === "loading") {
				unsubPoll = subscribeIconPoll(() => {
					const next = sync();
					if (next !== null && next.kind !== "loading" && unsubPoll !== null) {
						const stop = unsubPoll;
						unsubPoll = null;
						stop();
					}
				});
			}
		};

		if (spellId !== undefined && spellId > 0 && spells !== null) {
			display = { kind: "loading" };
			void spells
				.reference(spellId)
				.then((reference) => {
					if (cancelled) return;
					if (
						reference.kind === "known" &&
						reference.artwork.kind === "ready"
					) {
						retainSpec(reference.artwork.spec);
					} else if (iconId !== undefined && iconId > 0) {
						retainSpec({ kind: "base", base: iconId });
					} else {
						display = failedIcon(`Unknown spell icon #${spellId}`);
					}
				})
				.catch(() => {
					if (!cancelled) {
						display = failedIcon(`Spell icon #${spellId} unavailable`);
					}
				});
		} else if (iconId !== undefined && iconId > 0) {
			const spec: UiIconSpec =
				itemType !== undefined ||
				underlayId !== undefined ||
				overlayId !== undefined ||
				uiEffects !== undefined
					? {
							kind: "item",
							base: iconId,
							itemType: itemType ?? 0,
							underlay: underlayId ?? null,
							overlay: overlayId ?? null,
							uiEffects: uiEffects ?? 0,
						}
					: { kind: "base", base: iconId };
			retainSpec(spec);
		} else {
			display = failedIcon("Missing DAT icon reference");
		}

		return () => {
			cancelled = true;
			if (unsubPoll !== null) {
				unsubPoll();
				unsubPoll = null;
			}
			const release = owner;
			owner = null;
			// Defer release past Svelte's DOM commit so a still-painted blob URL is never revoked mid-frame.
			if (release !== null) {
				void tick().then(() => repo.releaseOwner(release));
			}
		};
	});
</script>

<span
	class="plugin-ac-icon"
	style:width={`${size}px`}
	style:height={`${size}px`}
	{title}
>
	<UiIcon {display} />
</span>

<style>
	@layer components {
		.plugin-ac-icon {
			display: inline-flex;
			flex: 0 0 auto;
			align-items: center;
			justify-content: center;
		}
	}
</style>
