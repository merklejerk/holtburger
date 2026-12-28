---
title: '3D plugin development'
description: 'Build OS-sandboxed JavaScript and TypeScript plugins for Holtburger 3D with declarative UI, Live API parity, and hot reload.'
section: 'Plugins & API'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
</script>

Holtburger 3D (`h3d`) runs third-party JavaScript and TypeScript plugins inside OS-sandboxed Chromium Web Workers backed directly by the shared [Live API](/holtburger/live-api/) engine and declarative Svelte HUD host.

For every manifest field, `h3d.*` signature, declarative UI node prop, and cap, see the generated [3D plugin API reference](/holtburger/plugins/reference/). Machine-readable contract: [Download `holtburger-plugin.d.ts`](/holtburger/assets/plugins/holtburger-plugin.d.ts) · [Download `plugin-api-schema.json`](/holtburger/assets/plugins/plugin-api-schema.json).

<IllustratedProse name="qalabar">

## Architecture and security model

- **OS-sandboxed worker:** Each enabled plugin runs in its own V8 `Web Worker` inside a hidden, sandboxed Chromium process (`sandbox: true`, `contextIsolation: true`, `nodeIntegration: false`, `connect-src 'none'`). `fetch`, `XMLHttpRequest`, `WebSocket`, `EventSource`, `indexedDB`, `caches`, `BroadcastChannel`, and all Node/filesystem APIs are unavailable.
- **Single opt-in permission (outbound HTTPS):** Plugins declaring `"network"` entries in `manifest.json`—exact hostnames (`"asheron.fandom.com"`), subdomain wildcards (`"*.fandom.com"`), or `"*"` for any public HTTPS host—require explicit user approval before running and on any update that adds a domain. `h3d.http(...)` is proxied by Electron Main, blocks localhost and private LAN targets, validates every redirect hop (stripping `Authorization` across origins), and caps responses at 2 MiB.
- **In-world lifetime & Live API parity:** Plugins run strictly while a character is logged into the world (staying alive across portalspace teleports and stopping at character select) and talk directly to the internal `LiveApiEngine` pipe—even when the optional localhost `/api` server is off. `h3d` is async and distinct from the terminal client’s synchronous `HB` global; `/api` and `/bot` remain dedicated to external API agents.
- **Custom servers without raw retail opcodes:** Known retail opcodes are never exposed raw. For custom-server extensions, use `entity.properties.unknown`, the `custom_opcodes` event topic, and `send-custom-opcode` (which rejects all known retail opcodes).

</IllustratedProse>

## Package layout and `manifest.json`

A plugin is a folder (or plain `.zip` / `.hbplugin` archive up to 20 MiB uncompressed and 128 files; symlinks and `..` entries are rejected):

```text
my-plugin/
  manifest.json      # Metadata, version gates, icons, permissions, commands, actions
  plugin.js          # Single-file ES2022+ bundle (esbuild, vite, tsup, or plain JS)
  icon.svg           # Optional theme-tinted monochrome SVG emblem (<= 32 KiB, viewBox)
  icons/             # Optional named custom .svg button glyphs (up to 32, <= 32 KiB each)
  data/              # Optional read-only UTF-8 assets readable via h3d.loadAsset(...)
    quests.json
```

```json
{
  "id": "com.example.my-plugin",
  "name": "My Plugin",
  "version": "1.0.0",
  "author": "Your Name",
  "description": "Short summary shown in the Plugins Manager.",
  "icon": "icon.svg",
  "icons": { "portal": "icons/portal.svg" },
  "entry": "plugin.js",
  "pluginApi": 1,
  "liveApi": "^3.0.0",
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

Use reverse-DNS plugin IDs (such as `com.author.my-plugin`) to prevent collisions across authors. Version admission fails loud before execution: `pluginApi` must exactly equal the host integer (`1`), and `liveApi` must satisfy the host Live API SemVer (`3.0.0`). Optional `devSchemaHashes` warns in Diagnostics when either the Live API or declarative UI schema drifts.

## Zero-dependency TypeScript and TSX setup

Drop [`holtburger-plugin.d.ts`](/holtburger/assets/plugins/holtburger-plugin.d.ts) into your plugin folder and point `jsxFactory` at `h3d.h`—zero external runtime npm dependencies are required:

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

```tsx
function render(count: number): void {
  h3d.ui.setSurface({
    surfaceId: 'main',
    mode: 'window',
    title: 'Counter',
    tree: (
      <col gap="sm">
        <text text={`Clicks: ${count}`} bold />
        <button label="Increment" variant="primary" onClick="inc" />
      </col>
    )
  });
}
```

Bundle your TypeScript/TSX entry into a single `plugin.js` with `esbuild`, `tsup`, `rollup`, or `vite` (or author plain JavaScript directly).

## Icons, declarative UI, and chat filtering

- **Theme-tinted SVG icons (`manifest.icon` & `manifest.icons`):** Monochrome `.svg` files (≤ 32 KiB, `viewBox` required; no `<script>`, `<foreignObject>`, `on*=`, or external URLs) rendered via CSS `mask-image` tinted to the active theme’s `currentColor`.
- **Full-color game DAT artwork:** Use standalone `<ac-icon>` nodes or `icon: { kind: "dat", iconId?, spellId?, underlayId?, overlayId?, itemType?, uiEffects?, size? }` on `<button>` to render real game item and spell icons.
- **Surfaces (windows & overlays):** Each `h3d.ui.setSurface` entry defines a top-level UI container—either a themed floating `mode: "window"` or a frameless HUD `mode: "overlay"`. Overlays with `clickThrough: true` let background clicks pass straight to the 3D world while embedded buttons, toggles, inputs, selects, and links stay interactive.
- **Two-tier presentation chat filtering:** Use Tier-1 declarative rules (`h3d.command({ kind: "hud-upsert-chat-rules", rules: [...] })`) for sub-millisecond line or multi-line block suppression (ideal for `/myquests` scrapes), or Tier-2 `h3d.onChatFilter({ channels }, fn)` for stateful filtering (10 ms fail-open timeout, 5-strike breaker). Neither tier ever hides chat events from `LiveApiEngine` or sibling plugins.

Browse every surface option, all 18 UI node kinds, and every `h3d.*` method in the [3D plugin API reference](/holtburger/plugins/reference/).

## Developer workflow and sample plugins

1. Open **Plugins** in the launcher or in-game toolbar, open the dropdown attached to **Install plugin**, and choose **Link local folder…**. You can pick either a single plugin folder or a parent folder containing multiple plugins.
2. Edit files in your editor—linked folders hot-reload automatically (~120 ms debounce) while keeping open window/overlay placements and `h3d.devState` intact.
3. Choose **Open Plugin DevTools** from the same dropdown to attach Chrome DevTools (with `//# sourceURL=` breakpoints and CPU/heap profiling), run `/plugin reload <id>` in chat, or expand **Diagnostics** on any plugin row.

Four non-shipped sample plugins live in [`examples/plugins/`](https://github.com/merklejerk/holtburger/tree/main/apps/holtburger-3d/examples/plugins) in the repository:

| Sample              | Exercises                                                                                                                                                                                 |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `vitals-overlay`    | Frameless hybrid `clickThrough` HUD overlay, live vitals, DAT spell icon buttons, local `countdown`, and `h3d.devState` across hot reloads                                                |
| `quest-log-mini`    | Tabbed window, `/myquests` scraping with Tier-1 declarative chat suppression, searchable/sortable `table`, clickable coordinates, and character storage                                   |
| `loot-and-xp-tools` | Dual-surface plugin (XP overlay + inspector window), native `item-drop-slot` drag-and-drop (including `properties.unknown`), Tier-2 chat filtering, `/loot` command, and manifest actions |
| `wiki-lookup`       | Outbound HTTPS domain approval (`asheron.fandom.com`), `h3d.http()`, selected-target lookup, `/wiki <search>`, and clickable `https://` table links                                       |
