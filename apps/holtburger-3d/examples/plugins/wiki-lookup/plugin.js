// Dev sample exercising outbound HTTPS domain approval, h3d.http(), selection query, and https:// links.
const WIKI_ENDPOINT = "https://asheron.fandom.com/api.php";

let queryText = "";
let loading = false;
/** @type {string | null} */
let statusText =
	"Enter a quest, NPC, item, or spell name to search the AC Wiki.";
/** @type {string | null} */
let errorText = null;
/** @type {PluginTableRow[]} */
let rows = [];

function render() {
	h3d.ui.setSurface({
		surfaceId: "main",
		mode: "window",
		title: "AC Wiki Lookup",
		defaultWidth: 480,
		defaultHeight: 400,
		tree: h3d.h(
			"col",
			{ gap: "sm" },
			h3d.h(
				"row",
				{ gap: "xs", align: "end" },
				h3d.h("input", {
					label: "Search Asheron's Call Wiki",
					value: queryText,
					placeholder: "e.g. Olthoi Queen, Aerlinthe, Matron Hive…",
					onChange: "query-change",
					onSubmit: "search",
				}),
				h3d.h("button", {
					label: loading ? "Searching…" : "Search",
					variant: "primary",
					disabled: loading,
					onClick: "search",
				}),
				h3d.h("button", {
					label: "Target",
					title: "Search the currently selected in-world target",
					disabled: loading,
					onClick: "lookup-selected",
				}),
			),
			...(errorText !== null
				? [h3d.h("text", { text: errorText, tone: "error" })]
				: []),
			...(statusText !== null
				? [h3d.h("text", { text: statusText, tone: "muted" })]
				: []),
			h3d.h("table", {
				emptyText: "No results yet.",
				columns: [
					{ key: "title", label: "Article", sortable: true },
					{ key: "url", label: "Path" },
				],
				rows,
			}),
		),
	});
}

/** @param {string} rawQuery */
async function searchWiki(rawQuery) {
	const term = rawQuery.trim();
	queryText = term;
	if (term.length === 0) {
		errorText = null;
		statusText = "Enter a search term first.";
		rows = [];
		render();
		return;
	}
	loading = true;
	errorText = null;
	statusText = `Searching asheron.fandom.com for "${term}"…`;
	render();
	try {
		const url = `${WIKI_ENDPOINT}?action=opensearch&search=${encodeURIComponent(term)}&limit=12&namespace=0&format=json`;
		const res = await h3d.http({ url, method: "GET", timeoutMs: 10_000 });
		if (!res.ok) {
			throw new Error(`HTTP ${res.status}`);
		}
		/** @type {[string, string[], string[], string[]]} */
		const parsed = JSON.parse(res.bodyText);
		const titles = Array.isArray(parsed?.[1]) ? parsed[1] : [];
		const urls = Array.isArray(parsed?.[3]) ? parsed[3] : [];
		rows = titles.map((title, idx) => {
			const articleUrl = typeof urls[idx] === "string" ? urls[idx] : "";
			const safeHttps = articleUrl.startsWith("https://")
				? articleUrl
				: undefined;
			return {
				id: `${idx}:${title}`,
				cells: {
					title: safeHttps ? { text: title, externalUrl: safeHttps } : title,
					url: safeHttps
						? safeHttps.replace(/^https:\/\/asheron\.fandom\.com/, "")
						: "—",
				},
			};
		});
		statusText =
			rows.length > 0
				? `Found ${rows.length} article${rows.length === 1 ? "" : "s"} for "${term}". Click an article to open in your browser.`
				: `No wiki articles found for "${term}".`;
	} catch (err) {
		const message = err instanceof Error ? err.message : String(err);
		errorText = `Wiki request failed: ${message}`;
		statusText = null;
		rows = [];
	} finally {
		loading = false;
		render();
	}
}

async function lookupSelectedTarget() {
	errorText = null;
	try {
		/** @type {SelectionView} */
		const sel = await h3d.query({ kind: "selection" });
		const guid = sel?.guid;
		if (typeof guid !== "number") {
			statusText = "No target currently selected in-world.";
			render();
			return;
		}
		/** @type {EntityDetail} */
		const detail = await h3d.query({ kind: "entity-detail", guid });
		const name = detail?.name?.trim() ?? "";
		if (name.length === 0) {
			statusText = "Selected target has no name.";
			render();
			return;
		}
		await searchWiki(name);
	} catch (err) {
		const message = err instanceof Error ? err.message : String(err);
		errorText = `Could not inspect selection: ${message}`;
		render();
	}
}

h3d.onUiEvent((ev) => {
	if (ev.action === "query-change" && typeof ev.payload === "string") {
		queryText = ev.payload;
	} else if (ev.action === "search") {
		const submitted = typeof ev.payload === "string" ? ev.payload : queryText;
		void searchWiki(submitted);
	} else if (ev.action === "lookup-selected") {
		void lookupSelectedTarget();
	}
});

h3d.onCommand("wiki", (args) => {
	void searchWiki(String(args));
});

h3d.onAction("lookup-selected", () => {
	void lookupSelectedTarget();
});

render();
