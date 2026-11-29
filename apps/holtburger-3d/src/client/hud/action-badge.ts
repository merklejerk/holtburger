import { z } from "zod";
import type { ClientActionBar } from "./action-bar-state.js";

/** Curated emoji choices shared by custom action-cell badge pickers and persisted actions. */
export const ACTION_BADGE_ICONS = [
	"⭐",
	"❤️",
	"♦️",
	"🔵",
	"🟩",
	"🔺",
	"🌙",
	"☀️",
	"❄️",
	"🍀",
	"⚡",
	"🔥",
	"✨",
	"🌟",
	"💫",
	"💖",
	"💜",
	"💙",
	"💚",
	"🧡",
	"💛",
	"🤍",
	"🖤",
	"💔",
	"🔴",
	"🟠",
	"🟡",
	"🟢",
	"🟣",
	"⚫",
	"⚪",
	"🔶",
	"🔷",
	"🔸",
	"🔹",
	"🔻",
	"💎",
	"⚔️",
	"🛡️",
	"🏹",
	"🪓",
	"🔨",
	"🗡️",
	"🔮",
	"🪄",
	"📜",
	"📖",
	"🧪",
	"👑",
	"💀",
	"👻",
	"🐉",
	"🐺",
	"🦊",
	"🦁",
	"🐻",
	"🦅",
	"🦉",
	"🦋",
	"🐍",
	"🌞",
	"🌈",
	"☁️",
	"🌧️",
	"🌊",
	"💧",
	"🌪️",
	"🌋",
	"🌲",
	"🌸",
	"🌻",
	"🍁",
	"🎯",
	"🎲",
	"♠️",
	"♣️",
	"🧭",
	"⚓",
	"🏔️",
	"🏰",
	"🗝️",
	"🔔",
	"🎵",
	"⚖️",
] as const;

export type ActionBadgeIcon = (typeof ACTION_BADGE_ICONS)[number];

export const actionBadgeIconSchema = z.enum(ACTION_BADGE_ICONS);

/** Draft defaults avoid icons already saved anywhere in this character's action bars. */
export function chooseActionBadgeIcon(
	bars: readonly ClientActionBar[],
): ActionBadgeIcon {
	const used = new Set<ActionBadgeIcon>(
		bars.flatMap((bar) =>
			bar.slots.flatMap((content) =>
				content?.kind === "loadout" || content?.kind === "chat-macro"
					? [content.icon]
					: [],
			),
		),
	);
	const unused = ACTION_BADGE_ICONS.filter((icon) => !used.has(icon));
	// Palette exhaustion still permits creation; saved icons are suggestions, not reservations.
	const choices = unused.length === 0 ? ACTION_BADGE_ICONS : unused;
	return choices[Math.floor(Math.random() * choices.length)];
}
