# Holtburger 3D Plugin Guide

Holtburger 3D (`h3d`) supports JavaScript and TypeScript plugins that run inside an OS-sandboxed Chromium `Web Worker` and interact with the game exclusively through Holtburger's shared Live API and declarative Svelte HUD host.

For the complete auto-generated schema, `h3d.*` runtime global, and 18-node declarative UI reference, see [`PLUGIN_API_REFERENCE.md`](./PLUGIN_API_REFERENCE.md), [`holtburger-plugin.d.ts`](./holtburger-plugin.d.ts), and [`plugin-api-schema.json`](./plugin-api-schema.json).

## Architecture & Security Model

- **Sandboxed Execution**: Each enabled plugin runs in its own V8 `Web Worker` inside a hidden, OS-sandboxed Chromium process (`sandbox: true`, `nodeIntegration: false`, `contextIsolation: true`, `connect-src 'none'`). Direct `fetch`, `XMLHttpRequest`, `WebSocket`, `EventSource`, `indexedDB`, `caches`, `BroadcastChannel`, and all host filesystem / Node APIs are unavailable.
- **Single Opt-In Permission (Outbound Internet)**: Host OS access is never granted. Plugins that need outbound HTTP must declare entries under `"network"` in `manifest.json`—exact HTTPS hostnames (`"asheron.fandom.com"`), subdomain wildcards (`"*.fandom.com"`), or `"*"` for any public HTTPS host. Users explicitly approve that list before enabling the plugin (and whenever an update adds a new entry). Requests go through `h3d.http(...)`, proxied by Electron Main with HTTPS enforcement, localhost/private-LAN blocking, manual hop-by-hop redirect allowlist validation, a 2 MiB response cap, and configurable timeouts.
- **Live API Parity**: Every game query (`h3d.query`), preview (`h3d.preview`), command (`h3d.command`), and event stream (`h3d.onEvent`) routes directly through the internal sidecar `LiveApiEngine` pipe. Plugins run strictly while logged into the game world (staying alive across portalspace teleports and stopping at character select) and work even when the optional localhost HTTP/WS Live API server (`/api`) is turned off. Note: h3d plugins use the async `h3d` global (distinct from `holtburger-cli`'s synchronous `HB` scripting global), and `/api` / `/bot` chat commands remain dedicated to external Live API agents.
- **Unknown Opcodes & Custom Properties Only**: Known retail opcodes are never exposed in raw form—use structured Live API queries, events, and commands instead. For custom servers that introduce custom opcodes or numeric entity properties, use the `custom_opcodes` event topic, the `send-custom-opcode` command (which rejects all known retail opcodes), and `entity.properties.unknown`.

## Package Layout

Install from any plain `.zip` / `.hbplugin` archive or link a local folder directly from the Plugins Manager toolbar:

```text
my-plugin/
  manifest.json      # Required metadata, version gates, optional icon/network/commands/actions
  plugin.js          # Required single-file JS bundle (ES2022+, produced by any bundler or hand-written)
  icon.svg           # Optional theme-tinted monochrome SVG glyph (<= 32 KiB, must include viewBox)
  data/              # Optional read-only UTF-8 assets readable via h3d.loadAsset("file.json")
    quests.json
```

Zip extraction rejects `..`, absolute paths, symlinks, archives exceeding 20 MiB uncompressed, and archives with more than 128 files.

## `manifest.json` Reference

```json
{
	"id": "com.example.my-plugin",
	"name": "My Plugin",
	"version": "1.0.0",
	"author": "Your Name",
	"description": "Short summary shown in the Plugins Manager.",
	"icon": "icon.svg",
	"icons": {
		"portal": "icons/portal.svg"
	},
	"entry": "plugin.js",
	"pluginApi": 1,
	"liveApi": "^3.1.0",
	"network": ["raw.githubusercontent.com"],
	"commands": [
		{
			"name": "mycmd",
			"syntax": "/mycmd [args]",
			"description": "Runs a custom slash command."
		}
	],
	"actions": [{ "id": "toggle-main", "label": "Toggle My Plugin" }],
	"primary": { "kind": "surface", "surfaceId": "main" }
}
```

### Plugin Identity (`"id"`)

Each plugin declares a unique `"id"` (1–64 lowercase ASCII letters, digits, `-`, `_`, and optional single `.` separators). **Reverse-DNS naming** (e.g. `"com.author.my-plugin"` or `"org.myserver.quest-tracker"`) is strongly recommended to avoid collisions with other authors. Installing a newer archive with the same `"id"` upgrades the plugin in place while preserving its enablement, storage, and HUD placements.

### Collapsed Row Primary Trigger (`"primary"`)

Each plugin may optionally opt in to **at most one** primary button shown on its collapsed row in the Plugins Manager:

- `{ "kind": "surface", "surfaceId": "main", "label": "Main" }` — renders a single eye-icon visibility toggle (`Show`/`Hide` tooltip) for that surface while the plugin is running (`"label"` is optional).
- `{ "kind": "action", "actionId": "open-main" }` — renders a single button invoking a manifest-declared action (ideal for plugins that spawn windows ad-hoc on demand).
- Omit `"primary"` for headless/background plugins (e.g. chat filters) so their collapsed row stays clean. Expanding a plugin row reveals its description, `Reload`, `Unlink`/`Remove`, and a collapsible `Diagnostics` section; secondary surfaces and manifest actions remain accessible via the `Ctrl+K` Command Palette and `/plugin action`.

### Custom SVG Icons (`"icon"` & `"icons"`)

Plugins may bundle standalone `.svg` files (up to **32 KiB** each, must declare a `viewBox`, e.g. `viewBox="0 0 24 24"`):

- `"icon": "icon.svg"` sets the plugin's emblem across the Plugins Manager, Launcher, Command Palette, and `ClientHudWindow` titlebars.
- `"icons": { "portal": "icons/portal.svg" }` declares up to **32** named custom button icons referenced from declarative UI buttons via `icon: { kind: "custom", name: "portal" }`.
- SVG icons are rendered via CSS `mask-image` tinted to the active theme's `currentColor`—ensuring consistent contrast across dark, classic, light, and custom user themes. Author them as single-color silhouettes or stroked glyphs; active content (`<script>`, `<foreignObject>`, `on*=`, external URLs) is rejected.
- For full-color game artwork (items, spells, buffs), use `icon: { kind: "dat", iconId?, spellId?, underlayId?, overlayId?, itemType?, uiEffects?, size? }` on `button` or standalone `ac-icon` nodes.

### Version Admission Gate (Fail-Loud)

Holtburger does not ship backwards-compatibility shims for older plugin API versions:

1. `pluginApi` must exactly equal the host's monotonic integer (`1`).
2. `liveApi` must be a valid SemVer range satisfied by the host's Live API version (`3.1.0`).

Plugins that fail either check are marked `incompatible` before any Worker is spawned. A per-plugin **Force load (unsafe)** override is available on the incompatible banner for porting work, and optional `devSchemaHashes` warns when generated schemas drift.

## Zero-Dependency TypeScript & TSX Setup

Copy [`holtburger-plugin.d.ts`](./holtburger-plugin.d.ts) into your plugin directory and configure `tsconfig.json`:

```json
{
	"compilerOptions": {
		"target": "ES2022",
		"lib": ["ES2022"],
		"jsx": "react",
		"jsxFactory": "h3d.h",
		"strict": true,
		"noEmit": true
	},
	"include": ["holtburger-plugin.d.ts", "src/**/*.ts", "src/**/*.tsx"]
}
```

The Worker runtime injects `h3d.h` globally—zero external npm runtime dependencies are required. Bundle your entry into a single `plugin.js` with `esbuild`, `tsup`, `rollup`, `vite`, or plain JavaScript.

```tsx
function render(count: number) {
	h3d.ui.setSurface({
		surfaceId: "main",
		mode: "window",
		title: "Counter",
		tree: (
			<col gap="sm">
				<text text={`Clicks: ${count}`} bold />
				<button label="Increment" variant="primary" onClick="inc" />
			</col>
		),
	});
}
```

## Runtime Global (`h3d`)

| Member                                                                        | Description                                                                                                                                                                                                                                                        |
| :---------------------------------------------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `h3d.host`                                                                    | Frozen metadata object: `{ pluginId, pluginVersion, pluginApi, liveApi, liveApiSchemaHash, pluginUiSchemaHash }`.                                                                                                                                                  |
| `h3d.h(tag, props, ...children)`                                              | Built-in hyperscript / JSX factory supporting kebab-case intrinsic node kinds (`col`, `row`, `table`, `ac-icon`, `item-drop-slot`, etc.) and function components.                                                                                                  |
| `h3d.query(query)`                                                            | Runs a Live API `ApiQuery`.                                                                                                                                                                                                                                        |
| `h3d.preview(request)`                                                        | Runs a Live API `ApiPreviewRequest`.                                                                                                                                                                                                                               |
| `h3d.command(cmd, wait?)`                                                     | Runs an authoritative Live API `ApiCommand`.                                                                                                                                                                                                                       |
| `h3d.pollEvents(since, topics?, limit?)`                                      | Polls the Live API event ring buffer directly.                                                                                                                                                                                                                     |
| `h3d.onEvent(topics, fn)`                                                     | Subscribes to live pushed Live API events (`"*"` or topic names). Returns an unsubscribe callback.                                                                                                                                                                 |
| `h3d.onChatFilter({ channels }, fn)`                                          | Registers a Tier-2 imperative presentation chat filter (`{ action: "pass" }`, `{ action: "eat" }`, or `{ action: "modify", text?, prefix? }`). Subject to a 10 ms fail-open timeout and 5-strike circuit breaker. Never blinds `LiveApiEngine` or sibling plugins. |
| `h3d.onCommand(name, fn)`                                                     | Handles a manifest-declared slash command. Native commands always take precedence; colliding plugin commands are namespaced as `/<pluginId>:<name>`.                                                                                                               |
| `h3d.onAction(actionId, fn)`                                                  | Handles a manifest-declared action invoked from Plugins Manager, Command Palette (`Ctrl+K` / `Cmd+K`), or `/plugin action <pluginId> <actionId>`.                                                                                                                  |
| `h3d.onUiEvent(fn)`                                                           | Receives `{ surfaceId, action, payload }` from interactive declarative UI controls.                                                                                                                                                                                |
| `h3d.ui.setSurface(spec)` / `setSurfaceImmediate(spec)` / `removeSurface(id)` | Declares an instanced `mode: "window"` (`ClientHudWindow`) or `mode: "overlay"` (frameless HUD overlay with optional `clickThrough: true`). Each `(pluginId, surfaceId)` has independent persisted `HudPlacement` in HUD Layout Edit Mode.                         |
| `h3d.storage.{get,set,delete,keys}(scope, ...)`                               | Persisted JSON storage scoped to `"global"`, `"server"`, or `"character"`. Total quota is **256 MiB per plugin** across all scopes.                                                                                                                                |
| `h3d.loadAsset(filename)`                                                     | Reads a bundled UTF-8 file from the plugin's `data/` folder.                                                                                                                                                                                                       |
| `h3d.http(request)`                                                           | Proxied HTTPS request to a user-approved domain from `manifest.json` `"network"`.                                                                                                                                                                                  |
| `h3d.devState.{get,set}(key, ...)`                                            | Ephemeral session-only state preserved across hot reloads and cleared on exit.                                                                                                                                                                                     |

## Two-Tier Chat Filtering

1. **Tier 1 (Declarative Rules via Live API)**: Call `h3d.command({ kind: "hud-upsert-chat-rules", rules: [...] })` with `line` or multi-line `block` regex rules (`eat` or `style`) and optional `ttlMs`. Evaluated locally in Electron Main at sub-millisecond latency with zero Worker IPC hop—ideal for suppressing `/myquests` dumps while still receiving every raw line on `h3d.onEvent(["chat"], ...)`.
2. **Tier 2 (Imperative JS Filter)**: Call `h3d.onChatFilter({ channels: [...] }, fn)` for stateful or conditional filtering. Lines are batched over a strict FIFO queue to preserve burst ordering, fail open after 10 ms, and trip a circuit breaker after 5 consecutive failures.

## Declarative UI Catalog & Caps

- **Layout**: `col`, `row`, `grid`, `scroll`, `split`, `divider`, `tabs`
- **Display**: `text` (supports `parseCoords` for clickable waypoints, `entityGuid`, and `https://` `externalUrl`), `badge`, `progress`, `countdown` (ticks locally in Svelte), `ac-icon` (renders game DAT icon artwork)
- **Interactive**: `button` (text, icon-only, or icon+text supporting built-in HUD glyphs, custom `manifest.icons` SVGs, and full-color AC DAT icons; works inside `clickThrough: true` overlays while non-interactive background passes clicks to the 3D world), `toggle`, `select`, `input`, `table` (local search, sort, countdown cells, entity links, and `https://` links), `item-drop-slot` (integrates natively with h3d inventory drag-and-drop)
- **Limits**: Max 8 surfaces per plugin, 500 layout nodes, 2,000 table rows, and 512 KiB per surface commit, throttled to ≤ 15 Hz.

## Developer Workflow

1. Open **Plugins** in the Launcher footer or on the in-game shortcut dock (or press `Ctrl+K` / `Cmd+K` for the Command Palette).
2. Open the dropdown attached to **Install plugin** and choose **Link local folder…**, pointing at a plugin folder (or a parent folder of plugins) containing `manifest.json` and `plugin.js`.
3. Editing files inside a linked folder automatically hot-reloads the plugin Worker (~120 ms debounce) while preserving open window/overlay placements and `h3d.devState`.
4. Use `/plugin reload <id>` or click the **Reload** icon in the plugin's expanded drawer for manual restarts, choose **Open Plugin DevTools** from the **Install plugin** dropdown to attach Chrome DevTools (with `//# sourceURL=` breakpoints and heap/CPU profiling), and expand **Diagnostics** inside any plugin row to inspect logs, storage usage, commit bytes, and chat-filter latency.

## Local Sample Plugins

Four non-shipped sample plugins live under [`examples/plugins/`](./examples/plugins/) (excluded from packaged releases by `forge.config.cjs`):

- [`examples/plugins/vitals-overlay/`](./examples/plugins/vitals-overlay/): Frameless click-through HUD overlay displaying live vitals, a local countdown with an embedded icon button, and `h3d.devState` persistence.
- [`examples/plugins/quest-log-mini/`](./examples/plugins/quest-log-mini/): Tabbed window with `/myquests` scraping, Tier-1 declarative chat suppression, searchable/sortable table, local countdown timers, clickable coordinates, and character-scoped storage.
- [`examples/plugins/loot-and-xp-tools/`](./examples/plugins/loot-and-xp-tools/): Dual-surface plugin (click-through XP overlay + inspector window) exercising native `item-drop-slot` drag-and-drop (including `properties.unknown`), Tier-2 imperative chat filtering, `/loot` slash command, and manifest actions.
- [`examples/plugins/wiki-lookup/`](./examples/plugins/wiki-lookup/): Outbound HTTPS sample exercising domain approval (`asheron.fandom.com`), `h3d.http()`, selected-target lookup, `/wiki <search>`, and clickable `https://` table links.
