---
title: 'Live API & AI agents'
description: 'Connect bots, external tools, and AI agents to a running 3D or terminal client over localhost.'
section: 'Automation & API'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
import Media from '#lib/components/Media.svelte';
</script>

Holtburger includes an opt-in, localhost-only **Live API** shared by both the 3D client and the terminal client. It exposes typed game state, spatial queries, events, and actions over HTTP and WebSocket—and was designed from the start to be **agent-friendly**, so AI agents can inspect and drive a live session without custom glue code.

<Media id="live-api-overlays" />

<IllustratedProse name="qalabar">

## Connect an AI agent

1. **Enable the Live API:**
   - **3D client:** Type `/api on` (or `/api on PORT`) in chat for the current session, open **App settings → Live API** in the launcher to keep it enabled by default (leave the port blank for an automatic ephemeral port, or enter a fixed port), or launch with `--api` (and `--api-port PORT`).
   - **Terminal client:** Type `/api on` (or `/api on PORT`) in chat for the current session, or launch `holtburger-cli` with `--api` (and optionally `--api-port PORT`).
2. **Copy the starter prompt:** Enter the world and type `/api prompt` in chat. Holtburger copies a one-sentence prompt containing your running client's local URL to the clipboard.
3. **Paste it into your agent:** Paste the prompt into your AI coding or desktop agent (such as Claude Code, Codex, or Gemini CLI) along with your goal.

External tools and agents can also discover running sessions or inspect schemas from the command line without guessing state directories: run `holtburger-3d api` or `holtburger-cli api` (defaulting to `api instances`, with optional `--json`), `api guide` to print the offline agent primer, or `api schema [Name]` to list OpenAPI schema names or print one schema definition offline.

The starter prompt directs the agent to `GET /`, which serves a compact Markdown guide and live capability list so the agent can orient itself immediately without flooding its context window.

</IllustratedProse>

## Designed for AI agents

Instead of bolting an LLM wrapper onto a legacy plugin API, the Live API shapes its wire contract around how agents actually reason and work:

| Capability                                               | Why it matters for agents                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| -------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Token-efficient guide (`GET /`)                          | Returns a concise Markdown primer plus a live header of the client's current lifecycle state and active capabilities, rather than dumping a large spec up front.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| OpenAPI 3.1 & version detection (`GET /v1/openapi.json`) | Authoritative, typed schemas for every route, query, command, preview, event, and WebSocket frame—agents can pull individual types via `GET /v1/schemas` and `GET /v1/schema/{name}` (or offline via `api schema [Name]`) and compare `apiVersion` + `schemaHash` (`ETag` / `If-None-Match`) to detect contract changes cleanly without URL churn.                                                                                                                                                                                                                                                                                                                                                                                                                    |
| Dry-run previews (`POST /v1/preview`)                    | Check outdoor coordinate conversions, raycasts, sphere-sweeps, camera-free targeted jumps (`jump-to`), clearance-checked `walkable-surfaces` discovery, progression XP/credit quotes, inventory splits/moves, housing payment auto-fill, spell readiness, item use, salvage, and vendor or component-restock math without moving or sending packets to the server.                                                                                                                                                                                                                                                                                                                                                                                                    |
| Blocking settlement (`wait: settled`)                    | Commands that finish asynchronously (steering, targeted jumps, progression, book page reads, housing payments/management, spells, appraisals, combat stance, inventory actions including splits and auto-merge) can wait for their outcome instead of fragile sleep loops.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| Spatial & visual sensing                                 | Indoor cell-portal topology (`GET /v1/world/cells`) for dungeon navigation, plus HUD-free 3D viewport screenshots (`GET /v1/screenshot`) paired with frame-atomic camera projection metadata for pixel-to-world raycasting.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| 3D overlays & HUD feedback                               | Draw timed or persistent ground rings, 3D route polylines (with optional line width and depth testing), and entity-anchored callouts (nameplate pills and colored 3D beacons) in the 3D scene and read active markers back via `GET /v1/hud/markers`; pin a persistent click-through Markdown status panel (`hud-set-status` / `GET /v1/hud/status`, supporting bold, italic, underline, strikethrough, bullets, task checkboxes, and numbered lists), sync outdoor waypoints, play UI attention chimes, pop HUD toasts, and print local chat lines with clickable coordinates (`42.3N, 15.8E`) and `[Label](0xHEX)` entity links. Active automation movement (`move-to`, `approach`, `follow`, `jump-to`) also renders ground-aligned 3D target rings automatically. |
| Automatic instance discovery                             | Each active client publishes a user-private PID record (`instances/<pid>.json`) under the local state directory and removes it on exit. Run `holtburger-3d api` or `holtburger-cli api` (`--json` supported) to probe live endpoints across platforms.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |

## In-game controls and safety

The Live API is **disabled by default**. When enabled, it binds strictly to `127.0.0.1`, rejects requests with a browser `Origin` header, and enforces loopback `Host` headers to prevent DNS rebinding.

Use `/api` in chat (in either the 3D or terminal client) to toggle the server, check status, or pause automation at any time:

| Command               | Action                                                                                                                          |
| --------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `/api`                | Show whether the Live API is active, its localhost URL, and pause state (plus chime mute state in 3D)                           |
| `/api on [PORT]`      | Start the localhost Live API server for the current session (defaulting to your configured port or an ephemeral port)           |
| `/api off`            | Stop the localhost Live API server for the current session without changing saved settings                                      |
| `/api prompt`         | Copy (3D) or print (TUI) the one-line AI agent starter prompt for this running instance                                         |
| `/api say MESSAGE`    | Send a local message (`user-message` event on `automation`) directly to connected Live API clients without transmitting in-game |
| `/bot MESSAGE`        | Shorthand alias for `/api say MESSAGE`                                                                                          |
| `/api pause`          | Stop active automation steering/combat and reject further automation commands (passive 3D HUD feedback stays active)            |
| `/api resume`         | Allow automation commands again                                                                                                 |
| `/api clear`          | _(3D client)_ Clear all active Live API 3D world markers and entity callouts                                                    |
| `/api mute [on\|off]` | _(3D client)_ Toggle or set session-local muting for Live API audio cues                                                        |

In the 3D client, a compact HUD badge also appears while the Live API is active so you can inspect its state and open a menu to pause/resume automation, clear overlays, or mute chimes. When a tool or agent publishes a persistent status panel (`hud-set-status`), it mounts below the minimap by default with click-through body text and a slim scrollbar rail, and clears automatically when the session or Live API stops.

<Media id="live-api-status-panel" detail />

## For bots, tools, and scripts

External bots and companion tools use the same localhost server:

- **REST (`GET /v1/...`, `POST /v1/command`, `POST /v1/preview`):** Read typed snapshots of self, character sheet, nearby entities (including opened books), inventory, equipment, spellbook, housing, trade, vendor, and world cells, or long-poll `GET /v1/events?since=<seq>&waitMs=<ms>`.
- **Multiplexed WebSocket (`WS /v1/ws`):** Subscribe to semantic event topics with sequence catch-up, send multiplexed queries/commands, and opt into throttled live motion updates (`1`–`15 Hz`).
- **Shared engine with TUI scripts:** The [terminal client's JavaScript runtime](/holtburger/tui/scripting/) runs on the same underlying Live API engine. Use the Live API when you want an external language, bot framework, or AI agent in either client; use TUI scripts when you want a self-contained headless bot.

Browse the generated [Live API reference](/holtburger/live-api/reference/) (or download [`openapi.json`](/holtburger/assets/live-api/openapi.json) and TypeScript declarations [`live-api.d.ts`](/holtburger/assets/live-api/live-api.d.ts)) for every route, command, preview, event, WebSocket frame, and schema. You can also read `GET /`, `GET /v1/openapi.json`, or `GET /v1/schema/{name}` directly from a running client.
