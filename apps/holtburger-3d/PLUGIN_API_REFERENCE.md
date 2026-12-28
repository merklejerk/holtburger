# Holtburger 3D Plugin API Reference

Generated from the authoritative Zod plugin schemas (**Plugin API v1** · **Live API v3.0.0**). For architecture, sandboxing, TSX setup, and developer workflow, see the [3D plugin development guide](./PLUGINS.md). Machine-readable contract: [Download `holtburger-plugin.d.ts`](./holtburger-plugin.d.ts) · [Download `plugin-api-schema.json`](./plugin-api-schema.json).

## Contract versions and limits

| Parameter | Value |
| --------- | ----- |
| `HOST_PLUGIN_API` | `1` (exact integer match required) |
| Host Live API version | `3.0.0` (SemVer range checked) |
| `liveApiSchemaHash` | `77b9bd6590280425` (64-bit FNV-1a over `openapi.json`) |
| `pluginUiSchemaHash` | `94cdc7304d819f42` (64-bit FNV-1a over UI schema + caps) |
| Max archive size / entries | 20 MiB uncompressed · 128 files |
| Max entrypoint / static asset | 8 MiB `plugin.js` · 4 MiB per `data/` asset |
| Max SVG icons | 32 KiB each · up to 32 custom `manifest.icons` |
| Persisted KV storage quota | 256 MiB total per plugin across all scopes |
| Declarative UI caps | 8 surfaces · 500 nodes · 2,000 table rows · 512 KiB/commit · ≤ 15 Hz (66 ms min interval) |
| Outbound HTTPS proxy caps | 2 MiB response · 5 redirects · 10000 ms default / 30000 ms max timeout |
| Tier-2 chat filter guard | 10 ms fail-open timeout · 5-strike circuit breaker |

## Manifest schema (`manifest.json`)

Validated strictly before any Worker is spawned. Unknown keys are rejected. Plugins always run in-world only (staying alive across portalspace teleports and stopping at character select).

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `id` | `string` | Yes | Unique plugin identifier (lowercase ASCII letters, digits, `-`, `_`, and optional single `.` separators). Reverse-DNS namespacing (e.g. `com.author.my-plugin`) is recommended. — length 1..64; pattern `^[a-z0-9][a-z0-9_-]*(?:\.[a-z0-9][a-z0-9_-]*)*$` |
| `name` | `string` | Yes | Display name shown in the Plugins Manager, Command Palette, and dialogs. — length 1..80 |
| `version` | `string` | Yes | Valid SemVer package version (e.g. `1.0.0`). |
| `author` | `string` | No | Optional author name or handle shown in the expanded plugin row. — length 1..80 |
| `description` | `string` | No | Optional short summary shown in the expanded plugin row. — length 0..400 |
| `icon` | `string` | No | Optional relative `.svg` emblem path (≤ 32 KiB, `viewBox` required), rendered theme-tinted via CSS `mask-image`. — length 5..128 |
| `icons` | Record&lt;string, `string`&gt; | No | Optional map of up to 32 named custom `.svg` button glyphs (`name -> relative .svg path`, ≤ 32 KiB each, `viewBox` required). — default `{}` |
| `entry` | `string` | No | Relative path to the bundled ES2022+ entrypoint script. — default `"plugin.js"`; length 1..128 |
| `pluginApi` | `integer` | Yes | Exact host Plugin API integer required by this plugin (no backwards-compatibility shims). — &gt; 0 |
| `liveApi` | `string` | Yes | SemVer range satisfied by the host Live API version (e.g. `^3.0.0`). |
| `network` | `string`[] | No | Opt-in outbound HTTPS allowlist: exact hostnames (`api.treestats.net`), subdomain wildcards (`*.fandom.com`), or `*` for any public HTTPS host. Localhost and private LAN hosts are always blocked. — default `[]`; items 0..32 |
| `commands` | `{ name: string; syntax?: string; description: string }`[] | No | Manifest-declared slash commands registered in h3d chat autocomplete (`{ name, syntax?, description }`). — default `[]`; items 0..32 |
| `actions` | `{ id: string; label: string }`[] | No | Manifest-declared actions exposed in the Command Palette (`Ctrl+K`), `/plugin action`, and optional collapsed-row primary trigger (`{ id, label }`). — default `[]`; items 0..64 |
| `primary` | `{ kind: "surface"; surfaceId: string; label?: string }` \| `{ kind: "action"; actionId: string }` | No | Optional single quick trigger shown on the plugin’s collapsed Plugins Manager row (`{ kind: "surface", surfaceId, label? }` or `{ kind: "action", actionId }`). |
| `devSchemaHashes` | `{ liveApiSchemaHash?: string; pluginUiSchemaHash?: string }` | No | Optional developer drift-check fingerprints copied from `holtburger-plugin.d.ts` (`{ liveApiSchemaHash?, pluginUiSchemaHash? }`). |

### Icon validation rules

- Every `.svg` referenced by `icon` or `icons` must stay within the plugin root, be ≤ 32 KiB, and declare a `viewBox`.
- Active or external content (`<script>`, `<foreignObject>`, inline `on*=` attributes, `javascript:`, or external `http://`/`https://` URLs) is rejected.
- Icons render via CSS `mask-image` tinted to the active theme’s `currentColor`.

## Runtime global (`h3d`)

Each enabled plugin runs in its own isolated V8 `Web Worker` inside a hardened Chromium process (`sandbox: true`, `contextIsolation: true`, `connect-src 'none'`). Standard JS built-ins plus `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval`, and `console.{log,info,warn,error}` are available; `fetch`, `XMLHttpRequest`, `WebSocket`, `EventSource`, `indexedDB`, `caches`, `BroadcastChannel`, and all Node/filesystem APIs are removed.

### Metadata and hyperscript

| Member | Signature | Behavior |
| ------ | --------- | -------- |
| `h3d.host` | `Readonly<PluginWorkerBootInfo>` | Frozen metadata `{ pluginId, pluginVersion, pluginApi, liveApi, liveApiSchemaHash, pluginUiSchemaHash }`. |
| `h3d.h` | `h(tag, props, ...children): PluginUiNode` | Zero-dependency JSX / hyperscript factory (`"jsx": "react", "jsxFactory": "h3d.h"`). Accepts kebab-case intrinsic node tags (`col`, `row`, `table`, `ac-icon`, `item-drop-slot`, etc.) or function components. |
| `h3d.log` | `log(...args): void` | Appends a timestamped entry to the plugin’s Diagnostics drawer and DevTools console. |

### Live API bridge

All game reads, previews, commands, and events route directly through the internal sidecar `LiveApiEngine` pipe (works even when `/api` is off). Every query, preview, command, and event type is identical to the [Live API reference](../../crates/holtburger-live-api/API_REFERENCE.md).

| Member | Signature | Behavior |
| ------ | --------- | -------- |
| `h3d.query` | `query<T>(query: ApiQuery): Promise<T>` | Executes any read-only [`ApiQuery`](../../crates/holtburger-live-api/API_REFERENCE.md#websocket-queries). |
| `h3d.preview` | `preview<T>(request: ApiPreviewRequest): Promise<T>` | Runs a side-effect-free [`ApiPreviewRequest`](../../crates/holtburger-live-api/API_REFERENCE.md#previews). |
| `h3d.command` | `command(command: ApiCommand, wait?: WaitPolicy): Promise<CommandResponse>` | Executes an authoritative [`ApiCommand`](../../crates/holtburger-live-api/API_REFERENCE.md#commands) (default wait: `accepted`). |
| `h3d.pollEvents` | `pollEvents(since, topics?, limit?): Promise<EventsPage>` | Reads directly from the Live API event ring buffer (`limit` 1..500). |
| `h3d.onEvent` | `onEvent(topics, handler): () => void` | Subscribes to pushed [`ApiEventEnvelope`](../../crates/holtburger-live-api/API_REFERENCE.md#events) topics (`"*"` or one/more `ApiEventTopic` strings, including `"custom_opcodes"`). Returns an unsubscribe callback. |

### Interaction, UI, storage, assets, and HTTP

| Member | Signature | Behavior |
| ------ | --------- | -------- |
| `h3d.onChatFilter` | `onChatFilter({ channels? }, handler): () => void` | Registers a synchronous Tier-2 presentation chat filter (see [Chat filtering](#chat-filtering)). Returns an unsubscribe callback. |
| `h3d.onCommand` | `onCommand(name, handler): () => void` | Handles a manifest-declared slash command (`(args: string) => void \| Promise<void>`). Native commands always win; collisions namespace as `/<pluginId>:<name>`. |
| `h3d.onAction` | `onAction(actionId, handler): () => void` | Handles a manifest-declared action invoked from the Plugins Manager, Command Palette (`Ctrl+K`), or `/plugin action <pluginId> <actionId>`. |
| `h3d.onUiEvent` | `onUiEvent(handler): () => void` | Receives `{ surfaceId, action, payload }` emitted by interactive declarative UI nodes. |
| `h3d.ui.setSurface` | `setSurface(spec: PluginSurfaceSpec): void` | Declares or updates a window or overlay surface (worker-coalesced and host-throttled to ≤ 15 Hz). |
| `h3d.ui.setSurfaceImmediate` | `setSurfaceImmediate(spec: PluginSurfaceSpec): void` | Sends a surface update without worker-side coalescing (still subject to Electron Main’s 15 Hz cap). |
| `h3d.ui.removeSurface` | `removeSurface(surfaceId: string): void` | Unmounts a declared surface. |
| `h3d.storage.get` | `get<T>(scope, key): Promise<T \| null>` | Reads a persisted JSON value from `"global"`, `"server"`, or `"character"` scope. |
| `h3d.storage.set` | `set(scope, key, value): Promise<void>` | Writes a JSON-serializable value (enforces the 256 MiB per-plugin quota across all scopes). |
| `h3d.storage.delete` | `delete(scope, key): Promise<void>` | Deletes a stored key. |
| `h3d.storage.keys` | `keys(scope): Promise<string[]>` | Lists all stored keys in `scope`. |
| `h3d.loadAsset` | `loadAsset(filename: string): Promise<string>` | Reads a bundled static UTF-8 file from `<pluginRoot>/data/<filename>` as a raw string (no path traversal; parse JSON inside the worker if needed). |
| `h3d.http` | `http(request: PluginHttpRequest): Promise<PluginHttpResponse>` | Executes an allowlisted HTTPS request via Electron Main’s proxy (see [Outbound HTTPS proxy](#outbound-https-proxy)). |
| `h3d.devState.get` / `set` | `get<T>(key)` / `set(key, value)` | Ephemeral session-only state preserved across hot reloads and cleared on exit. |

## Declarative UI surfaces (`PluginSurfaceSpec`)

Each `(pluginId, surfaceId)` pair receives an independent persisted `HudPlacement` and visibility toggle managed by `PluginUiStore`.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `surfaceId` | `string` | Yes | Stable slug unique within this plugin (persists placement and visibility). — length 1..64; pattern `^[a-z0-9][a-z0-9_-]*$` |
| `mode` | `"window"` \| `"overlay"` | Yes | `window` mounts a floating `ClientHudWindow`; `overlay` mounts a frameless `HudPanel`. |
| `title` | `string` | Yes | Window titlebar text or overlay header label. — length 1..80 |
| `defaultWidth` | `number` | No | Initial preferred width in logical HUD pixels before user resizing. — range 120..1600 |
| `defaultHeight` | `number` | No | Initial preferred height in logical HUD pixels before user resizing. — range 48..1200 |
| `minWidth` | `number` | No | Minimum width in logical HUD pixels. — range 100..1200 |
| `minHeight` | `number` | No | Minimum height in logical HUD pixels. — range 40..900 |
| `resizable` | `boolean` | No | Allow resizing the surface in runtime (`window`) or HUD layout mode (`overlay`). |
| `clickThrough` | `boolean` | No | For `overlay` surfaces: lets non-interactive background clicks hit the 3D world while embedded buttons, inputs, selects, and links stay interactive. |
| `defaultVisible` | `boolean` | No | Initial visibility before the user toggles the surface. |
| `tree` | [`PluginUiNode`](#declarative-ui-nodes) | Yes | Root declarative `PluginUiNode` tree (at most 500 nodes, 2,000 table rows, and 512 KiB per commit). |

### Shared UI enums

| Enum | Allowed values |
| ---- | -------------- |
| `PluginSurfaceMode` | `"window"` \| `"overlay"` |
| `PluginTone` | `"default"` \| `"muted"` \| `"accent"` \| `"info"` \| `"success"` \| `"warn"` \| `"error"` |
| `PluginGap` | `"none"` \| `"xs"` \| `"sm"` \| `"md"` \| `"lg"` |
| `PluginAlign` | `"start"` \| `"center"` \| `"end"` \| `"stretch"` \| `"baseline"` |
| `PluginJustify` | `"start"` \| `"center"` \| `"end"` \| `"between"` |
| `PluginBuiltinIcon` | `"add"` \| `"bell"` \| `"download"` \| `"edit"` \| `"examine"` \| `"eye"` \| `"lock"` \| `"pause"` \| `"play"` \| `"remove"` \| `"reset"` \| `"settings"` \| `"speech"` \| `"tag"` \| `"teleport"` \| `"unlock"` |
| `PluginTableColumn.kind` | `"text"` \| `"badge"` \| `"countdown"` |

## Declarative UI nodes

### Layout nodes

#### `col`

Vertical flex stack (`flex-direction: column`).

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `gap` | `"none"` \| `"xs"` \| `"sm"` \| `"md"` \| `"lg"` | No | — |
| `align` | `"start"` \| `"center"` \| `"end"` \| `"stretch"` \| `"baseline"` | No | — |
| `justify` | `"start"` \| `"center"` \| `"end"` \| `"between"` | No | — |
| `wrap` | `boolean` | No | — |
| `children` | [`PluginUiNode`](#declarative-ui-nodes)[] | Yes | — |

#### `row`

Horizontal flex row (`flex-direction: row`).

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `gap` | `"none"` \| `"xs"` \| `"sm"` \| `"md"` \| `"lg"` | No | — |
| `align` | `"start"` \| `"center"` \| `"end"` \| `"stretch"` \| `"baseline"` | No | — |
| `justify` | `"start"` \| `"center"` \| `"end"` \| `"between"` | No | — |
| `wrap` | `boolean` | No | — |
| `children` | [`PluginUiNode`](#declarative-ui-nodes)[] | Yes | — |

#### `grid`

Equal-column CSS grid layout.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `columns` | `integer` | Yes | range 1..12 |
| `gap` | `"none"` \| `"xs"` \| `"sm"` \| `"md"` \| `"lg"` | No | — |
| `children` | [`PluginUiNode`](#declarative-ui-nodes)[] | Yes | — |

#### `scroll`

Vertically scrollable flex container.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `maxHeight` | `number` | No | range 32..2000 |
| `children` | [`PluginUiNode`](#declarative-ui-nodes)[] | Yes | — |

#### `split`

Two-pane horizontal split with configurable left-pane ratio.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `direction` | `"horizontal"` \| `"vertical"` | No | — |
| `ratio` | `number` | No | range 0.1..0.9 |
| `first` | [`PluginUiNode`](#declarative-ui-nodes) | Yes | — |
| `second` | [`PluginUiNode`](#declarative-ui-nodes) | Yes | — |

#### `divider`

Horizontal hairline separator.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |

#### `tabs`

Tabbed container backed by shared `UiTabs` / `UiTabPanel` (inactive tabs remain mounted).

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `active` | `string` | Yes | length 1..64 |
| `onChange` | `string` | No | length 1..64 |
| `tabs` | `{ id: string; label: string; body: [PluginUiNode](#declarative-ui-nodes) }`[] | Yes | items 1..12 |

### Display nodes

#### `text`

Inline text span, optional clickable `https://` link, entity selector, or coordinate waypoint link.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `text` | `string` | Yes | length 0..4096 |
| `tone` | `"default"` \| `"muted"` \| `"accent"` \| `"info"` \| `"success"` \| `"warn"` \| `"error"` | No | — |
| `bold` | `boolean` | No | — |
| `mono` | `boolean` | No | — |
| `entityGuid` | `integer` | No | &gt; 0 |
| `externalUrl` | `string` | No | length 0..2048 |
| `parseCoords` | `boolean` | No | — |

#### `badge`

Rounded status pill with semantic tone.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `text` | `string` | Yes | length 1..64 |
| `tone` | `"default"` \| `"muted"` \| `"accent"` \| `"info"` \| `"success"` \| `"warn"` \| `"error"` | No | — |

#### `progress`

Labeled or unlabeled linear progress bar.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `value` | `number` | Yes | — |
| `max` | `number` | Yes | &gt; 0 |
| `label` | `string` | No | length 0..128 |
| `tone` | `"default"` \| `"muted"` \| `"accent"` \| `"info"` \| `"success"` \| `"warn"` \| `"error"` | No | — |

#### `countdown`

Wall-clock countdown ticking locally at 250 ms in Svelte (pauses when hidden).

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `endsAtMs` | `number` | Yes | — |
| `durationMs` | `number` | No | &gt; 0 |
| `label` | `string` | No | length 0..128 |
| `expiredText` | `string` | No | length 0..64 |
| `tone` | `"default"` \| `"muted"` \| `"accent"` \| `"info"` \| `"success"` \| `"warn"` \| `"error"` | No | — |

#### `ac-icon`

Full-color Asheron’s Call DAT artwork rendered via `UiIconRepository` (spell or composited item icon).

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `spellId` | `integer` | No | &gt; 0 |
| `iconId` | `integer` | No | range 0..∞ |
| `itemType` | `integer` | No | range 0..∞ |
| `underlayId` | `integer` | No | range 0..∞ |
| `overlayId` | `integer` | No | range 0..∞ |
| `uiEffects` | `integer` | No | range 0..∞ |
| `size` | `integer` | No | range 12..64 |
| `title` | `string` | No | length 0..128 |

### Interactive nodes

#### `button`

Themed button supporting text, built-in HUD glyphs, custom `manifest.icons` SVGs, and full-color DAT icons. Clickable inside `clickThrough: true` overlays.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `label` | `string` | No | length 1..80 |
| `icon` | `{ kind: "builtin"; name: "add" \| "bell" \| "download" \| "edit" \| "examine" \| "eye" \| "lock" \| "pause" \| "play" \| "remove" \| "reset" \| "settings" \| "speech" \| "tag" \| "teleport" \| "unlock" }` \| `{ kind: "custom"; name: string }` \| `{ kind: "dat"; spellId?: integer; iconId?: integer; itemType?: integer; underlayId?: integer; overlayId?: integer; uiEffects?: integer; size?: integer }` | No | — |
| `title` | `string` | No | length 1..160 |
| `variant` | `"default"` \| `"primary"` \| `"danger"` \| `"ghost"` | No | — |
| `disabled` | `boolean` | No | — |
| `onClick` | `string` | Yes | length 1..64 |
| `payload` | `string` | No | length 0..256 |

#### `toggle`

Themed checkbox emitting boolean `onChange` events.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `label` | `string` | Yes | length 1..128 |
| `checked` | `boolean` | Yes | — |
| `disabled` | `boolean` | No | — |
| `onChange` | `string` | Yes | length 1..64 |

#### `select`

Themed dropdown emitting the chosen option `value` on `onChange`.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `label` | `string` | No | length 0..128 |
| `value` | `string` | Yes | length 0..128 |
| `options` | `{ value: string; label: string }`[] | Yes | items 0..200 |
| `disabled` | `boolean` | No | — |
| `onChange` | `string` | Yes | length 1..64 |

#### `input`

Text or numeric input with 150 ms debounced `onChange` and Enter `onSubmit`.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `label` | `string` | No | length 0..128 |
| `value` | `string` | Yes | length 0..1024 |
| `placeholder` | `string` | No | length 0..128 |
| `inputKind` | `"text"` \| `"number"` | No | — |
| `disabled` | `boolean` | No | — |
| `onChange` | `string` | No | length 1..64 |
| `onSubmit` | `string` | No | length 1..64 |

#### `table`

Searchable, sortable data table supporting text, badge, countdown, entity-link, and external-link cells.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `searchable` | `boolean` | No | — |
| `searchPlaceholder` | `string` | No | length 0..80 |
| `emptyText` | `string` | No | length 0..128 |
| `defaultSort` | `{ key: string; direction: "asc" \| "desc" }` | No | — |
| `columns` | `{ key: string; label: string; sortable?: boolean; width?: number; align?: "left" \| "center" \| "right"; kind?: "text" \| "badge" \| "countdown" }`[] | Yes | items 1..20 |
| `rows` | `{ id: string; cells: Record&lt;string, string \| number \| boolean \| null \| object&gt; }`[] | Yes | items 0..2000 |
| `onRowClick` | `string` | No | length 1..64 |

#### `item-drop-slot`

Native h3d drag-and-drop item target emitting `{ itemGuid }` on `onDrop`.

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `key` | `string` | No | length 1..64 |
| `label` | `string` | No | length 0..80 |
| `placeholder` | `string` | No | length 0..128 |
| `itemGuid` | `integer` \| `null` | No | — |
| `itemName` | `string` \| `null` | No | — |
| `iconId` | `integer` \| `null` | No | — |
| `onDrop` | `string` | Yes | length 1..64 |
| `onClear` | `string` | No | length 1..64 |

## Chat filtering

Both chat filtering tiers are **strictly presentation-only**: eaten or modified lines affect only the h3d chat window and never hide or mutate `LiveApiEngine` events or sibling plugins.

- **Tier 1 (declarative):** Call `h3d.command({ kind: "hud-upsert-chat-rules", rules: [...] })` with `line` or multi-line `block` regex rules (`eat` or `style` `prefix`). Regex syntax is validated with Rust’s linear-time `regex` syntax (no lookaround or backreferences). See [`hud-upsert-chat-rules`](../../crates/holtburger-live-api/API_REFERENCE.md#commands).
- **Tier 2 (imperative):** Register `h3d.onChatFilter({ channels? }, handler)` receiving `{ channel, kind?, text, sender }`. Channel filters match both `channel` (normalized category) and `kind` (wire message kind); omitting `channels` matches all inbound chat. Lines run through a strict FIFO queue with a 10 ms fail-open timeout and a 5-strike circuit breaker.

### `PluginChatFilterVerdict`

Handlers may return `"pass"` or `"eat"` shorthands (normalized by the worker bootstrap) or one of the object verdicts below:

| Variant | Shape |
| ------- | ----- |
| `"pass"` | `{ action: "pass" }` |
| `"eat"` | `{ action: "eat" }` |
| `"modify"` | `{ action: "modify"; text?: string; prefix?: string }` |

## Storage and static assets

- **Scopes:** `"character"`, `"server"`, `"global"`.
- **Key rules:** length 1..128; pattern `^[a-zA-Z0-9][a-zA-Z0-9_.:-]*$`.
- **Quota:** 256 MiB total persisted JSON bytes per plugin across all scopes.
- **Static assets:** `h3d.loadAsset(filename)` reads a single filename (no `/`, `\`, or `..`) from `<pluginRoot>/data/` up to 4 MiB as UTF-8 text.

## Outbound HTTPS proxy

Every `h3d.http(request)` call requires a matching approved entry in `manifest.json` `"network"`. Non-HTTPS URLs, localhost/loopback hosts, `.local`/`.internal` suffixes, and private/link-local IP literals are unconditionally rejected. Redirects are followed manually up to 5 hops (re-checking the allowlist on every hop and stripping `Authorization` on cross-origin redirects), `Set-Cookie` response headers are stripped, and response bodies are capped at 2 MiB.

### `PluginHttpRequest`

| Field | Type | Required | Notes |
| ----- | ---- | -------- | ----- |
| `url` | `string` | Yes | Target `https://` URL whose hostname matches an approved `manifest.network` pattern. — length 1..2048 |
| `method` | `"GET"` \| `"POST"` \| `"PUT"` \| `"DELETE"` \| `"PATCH"` | No | HTTP method. — default `"GET"` |
| `headers` | Record&lt;string, `string`&gt; | No | Optional request headers (`Host`, `Cookie`, `Origin`, `Referer`, and hop-by-hop headers are stripped). |
| `body` | `string` | No | Optional UTF-8 request body (ignored for `GET`, up to 1 MiB). — length 0..1048576 |
| `timeoutMs` | `integer` | No | Per-request timeout in milliseconds (default 10,000 ms). — range 250..30000 |

### `PluginHttpResponse`

| Field | Type | Description |
| ----- | ---- | ----------- |
| `ok` | `boolean` | `true` for 2xx HTTP status codes. |
| `status` | `number` | Final HTTP status code. |
| `headers` | `Record<string, string>` | Lowercased response headers (`set-cookie` removed). |
| `bodyText` | `string` | UTF-8 response body text (≤ 2 MiB). |
