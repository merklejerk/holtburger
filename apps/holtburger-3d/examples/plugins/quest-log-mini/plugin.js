// Mini Oracle-style quest tracker sample demonstrating Tabs, Table, Countdown, Storage, and /myquests parsing.
const MYQUESTS_LINE_RE =
	/^([a-z0-9_]+)\s+-\s+(\d+)\s+solves\s+\((\d+)\)"([^"]*)"\s+(-?\d+)\s+(\d+)$/i;
const MYQUESTS_UNAVAILABLE_RE =
	/(?:unknown command|not (?:enabled|available|allowed)|do not have permission|disabled|invalid command)/i;

let activeTab = "quests";
/** @type {Array<{ name: string; solves: number; lastCompletedSec: number; message: string; maxSolves: number; minDeltaSec: number }>} */
let quests = [];
/** @type {Array<{ name: string; solves: number; lastCompletedSec: number; message: string; maxSolves: number; minDeltaSec: number }>} */
let pendingQuests = [];
let lastUpdatedLabel = "Never";
/** @type {string | null} */
let statusNotice = null;
let scraping = false;
/** @type {ReturnType<typeof setTimeout> | null} */
let scrapeTimer = null;

/** @returns {{ text: string; tone: PluginTone }} */
function formatStatus(q) {
	if (q.maxSolves === 1 && q.solves >= 1)
		return { text: "Complete", tone: "success" };
	const readyAtMs = (q.lastCompletedSec + q.minDeltaSec) * 1000;
	if (readyAtMs > Date.now()) return { text: "Cooldown", tone: "warn" };
	return { text: "Ready", tone: "accent" };
}

function render() {
	const rows = quests.map((q) => {
		const readyAtMs = (q.lastCompletedSec + q.minDeltaSec) * 1000;
		return {
			id: q.name,
			cells: {
				name: q.name,
				solves: q.solves,
				status: formatStatus(q),
				ready:
					readyAtMs > Date.now() ? { text: "", endsAtMs: readyAtMs } : "Ready",
				note: q.message || "—",
			},
		};
	});

	h3d.ui.setSurface({
		surfaceId: "main",
		mode: "window",
		title: "Quest Log Mini",
		defaultWidth: 520,
		defaultHeight: 420,
		tree: h3d.h(
			"col",
			{ gap: "sm" },
			h3d.h(
				"row",
				{ gap: "sm", align: "center", justify: "between" },
				h3d.h("button", {
					label: scraping ? "Syncing /myquests…" : "Refresh /myquests",
					variant: "primary",
					disabled: scraping,
					onClick: "refresh-quests",
				}),
				h3d.h("badge", {
					text: `Last sync: ${lastUpdatedLabel}`,
					tone: "muted",
				}),
			),
			...(statusNotice !== null
				? [h3d.h("text", { text: statusNotice, tone: "warn" })]
				: []),
			h3d.h("tabs", {
				active: activeTab,
				onChange: "switch-tab",
				tabs: [
					{
						id: "quests",
						label: `Quests (${quests.length})`,
						body: h3d.h("table", {
							searchable: true,
							searchPlaceholder: "Search quest flags…",
							emptyText:
								"Click 'Refresh /myquests' to populate your quest flags.",
							defaultSort: { key: "name", direction: "asc" },
							columns: [
								{ key: "name", label: "Flag", sortable: true },
								{
									key: "solves",
									label: "Solves",
									sortable: true,
									width: 64,
									align: "right",
								},
								{
									key: "status",
									label: "Status",
									sortable: true,
									kind: "badge",
									width: 92,
								},
								{
									key: "ready",
									label: "Timer",
									sortable: true,
									kind: "countdown",
									width: 96,
								},
								{ key: "note", label: "Message" },
							],
							rows,
						}),
					},
					{
						id: "about",
						label: "About",
						body: h3d.h(
							"col",
							{ gap: "xs" },
							h3d.h("text", {
								text: "This sample uses Tier-1 declarative chat rules to hide /myquests spam while parsing every line from Live API events.",
							}),
							h3d.h("text", {
								text: "Note: /myquests requires server support (some servers disable it for non-admin accounts).",
								tone: "muted",
							}),
							h3d.h("text", {
								text: "Try clicking a coordinate link like 42.3N, 15.8E to set a native waypoint!",
								parseCoords: true,
								tone: "accent",
							}),
						),
					},
				],
			}),
		),
	});
}

/** @param {string | null} unavailableReason */
function finishScrape(unavailableReason) {
	if (!scraping) return;
	scraping = false;
	if (scrapeTimer !== null) {
		clearTimeout(scrapeTimer);
		scrapeTimer = null;
	}
	if (pendingQuests.length > 0) {
		quests = pendingQuests;
		pendingQuests = [];
		statusNotice = null;
		lastUpdatedLabel = new Date().toLocaleTimeString();
		void h3d.storage.set("character", "quests", quests);
	} else {
		pendingQuests = [];
		statusNotice =
			unavailableReason ??
			"/myquests returned no quest flags (this command may be disabled on this server).";
		lastUpdatedLabel = quests.length > 0 ? "Cached" : "Unavailable";
	}
	render();
}

function scheduleScrapeFinish(delayMs) {
	if (scrapeTimer !== null) clearTimeout(scrapeTimer);
	scrapeTimer = setTimeout(() => finishScrape(null), delayMs);
}

async function triggerRefresh() {
	if (scraping) return;
	pendingQuests = [];
	statusNotice = null;
	scraping = true;
	lastUpdatedLabel = "Syncing…";
	scheduleScrapeFinish(4000);
	render();
	try {
		await h3d.command({
			kind: "hud-upsert-chat-rules",
			rules: [
				{
					id: "myquests-scrape",
					namespace: "quest-log-mini",
					channels: ["broadcast", "server", "system"],
					match: {
						kind: "line",
						pattern: '^[a-z0-9_]+\\s+-\\s+\\d+\\s+solves\\s+\\(\\d+\\)"',
					},
					action: { kind: "eat" },
					ttlMs: 4000,
				},
			],
		});
		await h3d.command({
			kind: "chat",
			action: { kind: "server-command", command: "/myquests" },
		});
	} catch (err) {
		const message = err instanceof Error ? err.message : String(err);
		h3d.log("quest-log-mini refresh failed:", message);
		finishScrape(`Failed to run /myquests: ${message}`);
	}
}

h3d.onEvent(["chat", "errors"], (envelope) => {
	if (!scraping) return;
	const ev = envelope.event;
	if (!ev) return;
	if (ev.kind === "error-notice" && typeof ev.message === "string") {
		if (pendingQuests.length === 0) {
			finishScrape(`/myquests unavailable: ${ev.message}`);
		}
		return;
	}
	if (ev.kind !== "chat" || typeof ev.message !== "string") return;
	const text = ev.message.trim();
	const match = MYQUESTS_LINE_RE.exec(text);
	if (match) {
		pendingQuests.push({
			name: match[1],
			solves: Number(match[2]),
			lastCompletedSec: Number(match[3]),
			message: match[4],
			maxSolves: Number(match[5]),
			minDeltaSec: Number(match[6]),
		});
		// Close scrape shortly after lines stop streaming in.
		scheduleScrapeFinish(1200);
		return;
	}
	if (pendingQuests.length === 0 && MYQUESTS_UNAVAILABLE_RE.test(text)) {
		finishScrape(`/myquests is not enabled on this server (${text}).`);
	}
});

h3d.onUiEvent((ev) => {
	if (ev.action === "switch-tab" && typeof ev.payload === "string") {
		activeTab = ev.payload;
		render();
	} else if (ev.action === "refresh-quests") {
		void triggerRefresh();
	}
});

h3d.onCommand("qlog", (args) => {
	if (String(args).trim().toLowerCase() === "refresh") {
		void triggerRefresh();
	} else {
		render();
	}
});

h3d.onAction("refresh", () => {
	void triggerRefresh();
});

void (async () => {
	const cached = await h3d.storage.get("character", "quests");
	if (Array.isArray(cached)) {
		quests = cached;
		lastUpdatedLabel = "Cached";
	}
	render();
})();
