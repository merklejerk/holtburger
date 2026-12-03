<!-- Generated from crates/holtburger-live-api/openapi.json and src/server/agent_guide.md. Do not edit by hand; run `npm run generate:live-api-docs`. -->

# Holtburger Live API Reference

Generated from the authoritative OpenAPI 3.1 contract (**API v1.0**). For setup, `/api` chat controls, and AI agent onboarding, see the [crate architecture](./ARCHITECTURE.md). Machine-readable schema: [`openapi.json`](./openapi.json) · [`live-api.d.ts`](./live-api.d.ts).

## Mental model and interaction rhythm

### Discovering the Exact Schema (Save Tokens)

`GET /v1/openapi.json` is the authoritative OpenAPI 3.1 contract for every route, query parameter, command variant, preview payload, event, and WebSocket frame. Because it is large, inspect one schema at a time instead of loading the entire document into context:

- List component schema names: `GET /v1/schemas` (or offline via `api schema`).
- Fetch a single component schema: `GET /v1/schema/{name}` (case-insensitive fallback, or offline via `api schema <Name>`) for any schema such as `components.schemas.ApiCommand`, `components.schemas.ApiPreviewRequest`, `components.schemas.ApiPreviewResponse`, `components.schemas.ApiQuery`, `components.schemas.ApiEvent`, `components.schemas.EntitySummary`, `components.schemas.CharacterSheetView`, `components.schemas.WsClientFrame`, or `components.schemas.WsServerFrame`.
- List endpoints: inspect top-level `paths` keys in `GET /v1/openapi.json` and their `summary` / `description`.

### Interaction Rhythm

- **Lifecycle & discovery**: Both `DiscoveryRecord.lifecycle` (from `api instances --json`) and `GET /v1/info` `ApiInfo.lifecycle` use the identical kebab-case `LifecyclePhase` string (`"in-world"`, `"portal-space"`, `"character-selection"`, etc.). `ApiInfo.lifecycleDetail` carries phase-specific tagged metadata when needed.
- **Reads (`GET /v1/...`)** are non-mutating snapshots executed on the client runtime loop. `GET /v1/self/sheet`, `GET /v1/self/enchantments`, and `SocialView.contracts` all return fully typed schemas.
- **Previews (`POST /v1/preview`)** run pure spatial, coordinate, spell, item-use, salvage, or vendor checks without moving or sending packets. Every `ApiPreviewResponse` is discriminated by `"kind"` matching the request kind (`salvage` and `spell-inspection` nest their inner tagged verdict under `"outcome"`).
- **Commands (`POST /v1/command`)** accept a `wait` policy (`timeoutMs` capped at `30000`):
  - `until: "accepted"` returns as soon as the command is admitted.
  - `until: "settled"` waits for async completion on commands that settle (navigation arrival, targeted jump touchdown, spell/use outcome, combat stance, inventory updates including `split` and `auto-merge-container`, appraisal, portal transition, or failure). For long walks exceeding 30s, use `until: "accepted"` and watch `navigation-finished` events.
- **Targeted jumps**: Use `POST /v1/preview` `jump-to` (with `target`, optional `normal`, optional `power`, and optional `includeTrajectory: true` for collision-simulated `WorldPosition[]` samples) to check reachability, predicted first-impact touchdown (`landedPosition`; note the character may coast slightly further on landing under ground friction), `apexZ` ceiling clearance, and flight time off-tick; execute with `POST /v1/command` `jump-to` (`until: "settled"` settles on `jump-finished` on the `movement` topic; heading is preserved and indoor `landblockId` accepts any resident cell or normalized landblock). When `power` is omitted on `jump-to`, core auto-solves the lowest ceiling-safe arc (including midpoint refinement across parapet lips and overhangs) and returns `accepted: false` with `rejected-unreachable` if no verified landing exists; calling `jump-to` while airborne returns `accepted: false` with `rejected-airborne` without interrupting an in-flight jump. Check `airborne` and `jump` on `GET /v1/self` for current ground/jump state.
- **Events**: long-poll `GET /v1/events?since=<seq>&waitMs=<ms>` (optionally filtered by `topics`) or connect to `WS /v1/ws` (JSON frames matching `WsClientFrame` / `WsServerFrame`) for live subscriptions, multiplexed requests, and opt-in throttled motion frames.
- **Co-op control**: Human user input always takes precedence and interrupts active automation steering. If the user pauses automation, commands return `automation_paused` until resumed.

### Asheron's Call & Client Mental Model

- **Coordinates & spaces**: Dereth is partitioned into landblocks (`landblockId`) and cells. Outdoor areas use N/S/E/W map coordinates (`outdoorCoords` on `GET /v1/self`; convert N/S/E/W ↔ `WorldPosition` via `POST /v1/preview` `outdoor-coords`, noting `position.coords.z` is `0.0` on `coords -> position` when `terrainResident: false`), while dungeons and interiors use cell-local `(x, y, z)` positions (`landblockId` = room `cellId` from `GET /v1/world/cells`) where outdoor map coordinates do not apply. Because `landblockId` is an unsigned `u32` (high IDs such as `0xC7210100` have bit 31 set), coerce bitwise masks with `>>> 0` in JavaScript/TypeScript. Do not assume straight-line travel works indoors—rely on `GET /v1/world/cells` portal topology, spatial previews (`raycast`, `sphere-sweep`), and `steer` commands.
- **Indoor cell topology (`GET /v1/world/cells`)**: EnvCell portal lists include visibility portals such as elevated windows, ceiling holes, and narrow transoms alongside doorways. Filter on `portal.walkable === true` for pathfinding and use `portal.floorCenter` (projected onto the doorway sill `minZ + 0.15`) rather than mid-doorway `portal.center` for steering and 3D overlays. When `portal.isOutdoor === true` (e.g. an outdoor building doorway), `portal.otherCellId` is `null`.
- **World entities vs. carried/equipped items**: Entity snapshots include placed world objects, carried/contained items (`container` is non-null), and equipped gear (`wielder` is non-null); contained and equipped items both have `distanceToSelf: null` and `bodyPosition: null`. Pass `includeFacts=true` on `GET /v1/entities` (or `filter.includeFacts: true` on WS `entities`) to include derived `facts` (`blocksMovement`, `isOpen`, `isLocked`, `useCapability`) directly on each `EntitySummary` without N+1 `entity-detail` calls. Non-default visual scale is exposed on `EntitySummary.scale` (omitted when `1.0`). For world entities, `position` is the server-authoritative pose while `bodyPosition` is the client's simulated/rendered spatial body pose (`GET /v1/self` exposes local runtime `position` alongside server `authoritativePosition`). Use `GET /v1/inventory` for full carried container/item summaries (names, WCIDs, stack counts, use capabilities) in one call—skipping `container.guid === openWorldContainer` when checking owned items, since `containers` also includes any currently open chest or corpse—`GET /v1/equipment` for equipped gear, or `GET /v1/entities?container=<guid>` for raw entity summaries. JSON `guid` fields are decimal `u32` (shared across nearby clients for world objects; private to your client for carried items).
- **Crafting, item use & inventory timing**: `POST /v1/preview` `item-use-target` checks client-side targeting bitmasks, ownership, location, and lockpick chance — Asheron's Call crafting recipes are server-authoritative, so `eligible: true` does not confirm a recipe exists. When `use-item` runs with `until: "settled"`, `outcome` returns `completion` (`weenieError` is `null` unless the server sent a protocol refusal), correlated crafting/system `messages`, and exact before/after carried-item diffs (`spawnedItems`, `updatedItems` with `previousStackCount`/`stackCount`, and `removedItems`, after draining any `CreateObject` packets trailing `UseDone`). Similarly, `inventory` `split` returns `createdItem` (full `InventoryItemView` including `container`) and `auto-merge-container` settles on `auto-merge-finished`. Every settled `CommandResponse.outcome` is discriminated by `"kind"`. Note that server-side pickup animations can keep the character briefly busy after `inventory` `pickup` settles on `updated`; if an immediately following `give` or `inventory` action settles with `settledBy: "rejected"` and a `"busy"` error (e.g. `"You're too busy!"`), wait briefly (~400ms) and retry.
- **Plan spell component stock** with `GET /v1/content/spells?known=true&include=effectiveComponents`. Filter by `search`, `school`, or comma-separated `ids` to fetch a batch. The `effectiveComponents` result accounts for foci, infused-school augmentations, and account personalization. When its `kind` is `ready`, use `ingredients[].wcid` to identify items and `ingredients[].unitsPerCast` to calculate stock for your planned casts. Sum quantities that share a WCID and carry the formula's `character` into the target edit. An ingredient with `wcid: null` has no resolved purchase template. Requery `pending` formulas after character or inventory data arrives. The top-level `components` are authored formula IDs. Spell inspection previews also resolve effective ingredients. To look up components by name or join formula IDs to WCIDs directly, use `GET /v1/content/spell-components?search=scarab`.
- **Saved component targets** are available via `GET /v1/self/component-targets`. Send `set-component-targets` with the returned `character` and `changes: { "kind": "edit", "quantities": [[itemTemplateId, target]] }` to edit targets or `changes: { "kind": "clear" }` to clear them. A target of zero removes that entry. Positive edits require the catalog. Read and clear are available independently of the open vendor and catalog.
- **Vendor restocking** uses `POST /v1/preview` with `kind: "vendor"`, the open `vendor` GUID, and `fill: {}` when `content.spell-components` is advertised. Optional `buys` and `sells` supply a starting draft. Fill uses the character's saved targets and accepts an optional `category` and positive pyreal `budget` for added purchases. Review `outcome.quote`, `outcome.fill.shortfalls`, and `outcome.fill.budgetReached`. Submit `outcome.fill.draft` with `kind: "vendor-trade"` to buy. Stock and prices are checked again at submission.
- **Doors, levers, chests, corpses & portals**: Doors that reject direct use (`facts.useCapability == "unsupported"`) must be opened via a nearby lever, switch, or key (note: puzzle levers/switches often appear under `door`, `item`, `static_object`, or `unknown` categories, and lockpicks appear under `category: "key"`). On doors, `facts.blocksMovement` is immediately authoritative pre-appraisal and `facts.isOpen` mirrors `!facts.blocksMovement` when `PropertyBool::Open` has not arrived yet (`facts.isLocked` remains `null` until appraised). Door switches toggle already-open doors shut: verify live door state at the switch right before activating it, and do not skip walking to a remote timed return switch merely because the door momentarily appears open from floors away. When `use-entity` targets a closed world container (chest or corpse) with `until: "settled"`, `outcome.openedContainer` reports whether the server actually opened it (`InventoryView.openWorldContainer == guid`), and server permission/lock refusals settle with `succeeded: false` and the server's refusal notice in `outcome.error`. Entering a portal transitions lifecycle through `portal-space` until back `in-world` and clears transient local navigation/overlays; portal summoning right after a teleport may hit `"You have been teleported too recently."` and require a ~4–5 s backoff retry.
- **Appraisal, combat & prompts**: Full item/creature stats are populated after requesting an appraisal. Combat actions require the appropriate combat mode/stance and weapon/spell prerequisites—use `GET /v1/content/spells?known=true` directly for decoded known spell metadata (`isBeneficial`, `castingRoute`). Server prompts (fellowship invites, allegiance, trade, etc.) surface as pending confirmations (`confirmationType` enum) or active session state.
- **Chat & h3d visual/audio hooks**: Local `ui-print` messages stay in the client and never go to the game server; `chat` commands transmit in-game (common Unicode dashes, curly quotes, and ellipses are automatically normalized to plain ASCII for AC server compatibility; `soul-emote` requires `peace` combat mode and is rejected both in combat stance and while the combat-to-peace sheathing animation is settling, so wait ~1–1.5 s after `set-combat-mode: "peace"` settles before emoting). For fellowship loot sharing, set `ShareFellowshipLoot` via `set-character-option` on the leader before `fellowship` `create` (the server snapshots it at creation time). Users can also message Live API clients locally via `/api say <message>` (or `/bot <message>`), which emits a `user-message` event on the `automation` topic (including while paused) without sending anything to the game server. In `h3d` clients (including recipients of in-game chat), outdoor coordinates (e.g. `42.3N, 15.8E`) render as clickable waypoint links and `[Label](0xHEX)` spans (convert decimal `guid` to 1..=8 case-insensitive hex digits for a non-zero `u32`) render as clickable entity selection tags (plain text in TUI/retail). When `h3d.hud` is advertised in `GET /v1/info` capabilities, the following player-assist primitives are available (and remain active even while automation is paused): transient toasts (`hud-toast`, with optional `cue` in `"info" | "success" | "warn" | "error" | "alert"` to play an attention chime in the same command), TTL 3D markers (`hud-upsert-markers` with `ring`, `polyline`, or `entity` callouts tracking moving GUIDs — use `entity.label` for short static tags up to 48 chars, not per-frame timers), synced outdoor waypoints (`GET /v1/hud/waypoint`, `hud-set-waypoint` accepting outdoor positions or outdoor building EnvCell positions, and `waypoint-changed` events on the `hud` topic), persistent text-only status tracker (`GET /v1/hud/status`, `hud-set-status` accepting optional `title` and basic markdown `content` with bold/italic/underline/strikethrough/bullet/checkbox/numbered lists, or `content: null` to hide, plus `status-changed` events on `hud`), synthesized UI attention chimes (`hud-play-cue`), and HUD-free screenshots (`GET /v1/screenshot`).

### Practical Bot & Automation Notes

- **Indoor navigation**: Prefer `portal.traversal == "walk"` over one-way `"drop"` portals in cell-graph routing, overlay closed doors (`category=door&includeFacts=true`) as blocked graph edges, and exit caves/buildings via `portal.isOutdoor === true` portals before running outdoor travel. When collapsing straight corridor spans or routing around mid-room pillars/altars, batch-verify waist-height clearance via `POST /v1/preview` `raycast` (`includeDynamicDoors: true`). On physical (`h3d`) clients, drops `>= 1.2 m` trigger edge protection and require `jump-to` rather than `steer`; on `holtburger-cli` (no edge protection), `steer` steps directly down. When racing timed doors, push past corridor mobs normally and only stop to clear a hostile if `steer` actually returns `stuck` or `timed-out` with a hostile blocking the path vector.
- **Outdoor terrain & edge protection**: Physical clients enforce grounded edge protection on slopes steeper than ~48° (`normal.z < 0.664`), so steering straight across steep ridges causes slow sideways edge-sliding. Use batched downward `POST /v1/preview` `raycast` calls (up to `64` rays per batch) to detect steep faces (`normal.z < 0.72` safety margin or abrupt elevation steps scaled to sample spacing), keep path clearance away from cliff-adjacent cells, allow re-planning on snags, and verify intermediate midpoints on radial flank probes so detours never select flat ground across a cliff rim.
- **Combat, LoS, & preemption**: Plan how survival actions (especially emergency self-healing) preempt long-running movement or interaction commands. Because `self.navigation.settled` briefly flips to `true` between consecutive waypoints, avoid triggering stationary corridor combat during those inter-hop gaps when racing a timed door. For casters, batch-check chest-height LoS with `raycast` and track `combat-feedback` events to cool down silently obstructed targets and adapt spell elements to creature resistances; restrict mobile casts while running to forward targets so casting does not turn the runner around.
- **Multi-bot coordination & irreversible steps**: In multi-bot parties, prefer the bot closest to a door/entity for live state instead of trusting a distant view, keep melee teammates within spell-support range (~24 m) of healers during outdoor travel, and avoid pausing a distant healer's travel for a hurt ally out of range. Let door-watching teammates advance asynchronously after a remote timed switch is pulled so the switch runner can immediately race the same timer, hold boss aggro until the party regroups forward at the boss room, verify required corpse loot in carried inventory (excluding `openWorldContainer`) before one-way portals, and reconcile portal entry idempotently per straggler.

## Endpoints

| Method | Path | Summary |
| ------ | ---- | ------- |
| `GET` | `/v1/characters` | List selectable characters |
| `GET` | `/v1/combat` | Get combat stance and engagement state |
| `POST` | `/v1/command` | Execute a live automation or UI/HUD command |
| `GET` | `/v1/content/skills` | List static skill definitions |
| `GET` | `/v1/content/spell-components` | List or search the spell component catalog |
| `GET` | `/v1/content/spells` | Search static spell catalog |
| `GET` | `/v1/content/spells/{id}` | Get a spell definition by ID |
| `GET` | `/v1/entities` | List nearby world entities |
| `GET` | `/v1/entities/{guid}` | Get detailed entity state |
| `GET` | `/v1/equipment` | Get equipped items |
| `GET` | `/v1/events` | Poll or long-poll semantic events |
| `GET` | `/v1/hud/status` | Get active persistent API status HUD panel (h3d only) |
| `GET` | `/v1/hud/waypoint` | Get active outdoor navigation waypoint (h3d only) |
| `GET` | `/v1/info` | Get client capabilities and session metadata |
| `GET` | `/v1/inventory` | Get inventory containers and currency |
| `POST` | `/v1/preview` | Evaluate a read-only world preview |
| `GET` | `/v1/schema/{name}` | Get one OpenAPI component schema by name |
| `GET` | `/v1/schemas` | List OpenAPI component schema names |
| `GET` | `/v1/screenshot` | Capture a HUD-free 3D viewport screenshot (h3d only) |
| `GET` | `/v1/selection` | Get currently selected entity GUID |
| `GET` | `/v1/self` | Get local player vitals, pose, and status |
| `GET` | `/v1/self/component-targets` | Get saved component restock targets |
| `GET` | `/v1/self/death-locations` | Get recorded death locations |
| `GET` | `/v1/self/enchantments` | Get active enchantments |
| `GET` | `/v1/self/options` | Get server-stored character options |
| `GET` | `/v1/self/recalls` | List available recall destinations |
| `GET` | `/v1/self/sheet` | Get full character sheet |
| `GET` | `/v1/self/spells` | Get known spells and cast target |
| `GET` | `/v1/social` | Get fellowship, allegiance, friends, squelch, and contracts |
| `GET` | `/v1/trade` | Get active player-to-player trade state |
| `GET` | `/v1/vendor` | Get currently open vendor inventory and rates |
| `GET` | `/v1/world/cells` | Get resident indoor cell-portal topology |
| `GET` | `/v1/ws` | Multiplexed WebSocket session for commands, queries, previews, and live event streams |

### `GET /v1/characters`

**List selectable characters.** Returns characters available during character selection; empty once in-world.

**Responses:** `200` → [`ClientCharacterSummary`](#clientcharactersummary)[]

### `GET /v1/combat`

Get combat stance and engagement state

**Responses:** `200` → [`CombatView`](#combatview)

### `POST /v1/command`

**Execute a live automation or UI/HUD command.** Submits an `ApiCommand` wrapped in `{"command": {"kind": "...", ...}}` with an optional `wait` policy (`accepted` or `settled`). All errors return structured JSON `{"code", "message"}`.

**Request body:** [`CommandRequest`](#commandrequest)

**Responses:** `200` → [`CommandResponse`](#commandresponse)

### `GET /v1/content/skills`

List static skill definitions

**Responses:** `200` → [`SkillDefinitionView`](#skilldefinitionview)[]

### `GET /v1/content/spell-components`

**List or search the spell component catalog.** Maps formula component IDs to names, categories, and item template IDs (WCIDs) for restocking.

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `search` | `query` | `string` \| `null` | No | Case-insensitive substring match on component name. |

**Responses:** `200` → [`SpellComponentView`](#spellcomponentview)[]

### `GET /v1/content/spells`

**Search static spell catalog.** Filter definitions by name, school, known spells, or comma-separated spell IDs. Request `include=effectiveComponents` for the active character's foci-aware formula and resolved item template IDs.

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `ids` | `query` | `string` \| `null` | No | Comma-separated decimal spell IDs. |
| `include` | `query` | [`SpellInclude`](#spellinclude) \| `null` | No | Include the active character's effective ingredients. |
| `known` | `query` | `boolean` | No | When `true`, returns only spells known by the local character. |
| `school` | `query` | `string` \| `null` | No | Case-insensitive substring match on magic school name. |
| `search` | `query` | `string` \| `null` | No | Case-insensitive substring match on spell name. |

**Responses:** `200` → [`SpellDefinitionView`](#spelldefinitionview)[]

### `GET /v1/content/spells/{id}`

**Get a spell definition by ID.** Request `include=effectiveComponents` for the active character's resolved ingredients.

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `id` | `path` | `integer` (uint32) | Yes | Decimal spell ID. |
| `include` | `query` | [`SpellInclude`](#spellinclude) \| `null` | No | Include the active character's effective ingredients. |

**Responses:** `200` → [`SpellDefinitionView`](#spelldefinitionview)

### `GET /v1/entities`

**List nearby world entities.** Returns world entities sorted by ascending `distanceToSelf`, with optional `maxDistance`, `category`, `name`, `wcid`, `container`, and `limit` filters.

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `category` | `query` | `string` \| `null` | No | Comma-separated entity categories to include: `player`, `npc`, `vendor`, `monster`, `weapon`, `apparel`, `container`, `item`, `consumable`, `money`, `key`, `writable`, `healing_kit`, `mana_stone`, `door`, `portal`, `life_stone`, `chest`, `wand`, `tool`, `static_object`, `unknown`. Note: puzzle levers, switches, and triggers do not have a dedicated category and often appear under `door`, `item`, `static_object`, or `unknown`. |
| `container` | `query` | [`Guid`](#guid) \| `null` | No | Restrict results to entities directly contained inside this container GUID (e.g. a backpack or `InventoryView.openWorldContainer`). |
| `includeFacts` | `query` | `boolean` | No | When `true`, attaches derived gameplay `facts` (including `blocksMovement`, `isOpen`, `isLocked`, `useCapability`) to each returned `EntitySummary`, avoiding N+1 `entity-detail` round-trips. |
| `limit` | `query` | `integer` (uint) \| `null` | No | Maximum number of nearest entities to return (results are sorted by ascending `distanceToSelf`). |
| `maxDistance` | `query` | `number` (float) \| `null` | No | Maximum distance in meters from the local player. |
| `name` | `query` | `string` \| `null` | No | Case-insensitive substring match against the entity name. |
| `wcid` | `query` | `integer` (uint32) \| `null` | No | Exact Weenie Class ID (WCID) filter. |

**Responses:** `200` → [`EntitySummary`](#entitysummary)[]

### `GET /v1/entities/{guid}`

**Get detailed entity state.** Returns summary, facts, combat/armor/weapon profiles, spellbook, and (when `properties=true`) full named WorldObject properties for decimal entity `guid`.

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `guid` | `path` | `integer` (uint32) | Yes | Decimal entity GUID. |
| `properties` | `query` | `boolean` | No | When `true`, includes full named `WorldObject` property maps. |

**Responses:** `200` → [`EntityDetail`](#entitydetail)

### `GET /v1/equipment`

**Get equipped items.** Returns items currently equipped on the local player with their raw equip masks and decoded slot names.

**Responses:** `200` → [`EquipmentView`](#equipmentview)

### `GET /v1/events`

**Poll or long-poll semantic events.** Returns ordered events with `seq > since`, optionally filtered by comma-separated `topics` and long-polled up to `waitMs` (max 30000ms).

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `limit` | `query` | `integer` (uint) | No | Maximum number of events to return in one page (`1..=500`, default `100`). |
| `since` | `query` | `integer` (uint64) | No | Return events with `seq > since` (default `0`). |
| `topics` | `query` | `string` \| `null` | No | Optional comma-separated topic names (e.g. `chat,combat,selection,hud,entities_lifecycle`). Valid topics match `ApiEventTopic`. |
| `waitMs` | `query` | `integer` (uint32) | No | Long-poll duration in milliseconds when no matching events are available yet (max `30000`). |

**Responses:** `200` → [`EventsPage`](#eventspage)

### `GET /v1/hud/status`

**Get active persistent API status HUD panel (h3d only).** Returns the active persistent text-only status panel displayed in h3d's HUD, or `null` when cleared/inactive.

**Responses:** `200` → [`HudStatusView`](#hudstatusview)

### `GET /v1/hud/waypoint`

**Get active outdoor navigation waypoint (h3d only).** Returns the active outdoor navigation waypoint shown on h3d's compass, minimap, and world map, or `null` when unset.

**Responses:** `200` → [`WaypointView`](#waypointview)

### `GET /v1/info`

**Get client capabilities and session metadata.** Returns API version, client kind, mounted capabilities, lifecycle state, character identity, pause state, and latest event sequence.

**Responses:** `200` → [`ApiInfo`](#apiinfo)

### `GET /v1/inventory`

**Get inventory containers and currency.** Returns pyreals, burden, carried containers with item GUIDs, open world container, and projectile supply.

**Responses:** `200` → [`InventoryView`](#inventoryview)

### `POST /v1/preview`

**Evaluate a read-only world preview.** Synchronously evaluates item-use eligibility, salvage outcome, vendor trade totals, spell inspection + readiness, outdoor coordinate conversion, static raycasts, or sphere sweeps without mutating world state.

**Request body:** [`ApiPreviewRequest`](#previews)

**Responses:** `200` → [`ApiPreviewResponse`](#previews)

### `GET /v1/schema/{name}`

**Get one OpenAPI component schema by name.** Returns the single JSON Schema definition from `components.schemas[name]` (case-insensitive fallback) without downloading the full OpenAPI document.

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `name` | `path` | `string` | Yes | OpenAPI component schema name (e.g. `ApiCommand`, `EntitySummary`, `CharacterSheetView`). |

**Responses:** `200` → `any`

### `GET /v1/schemas`

**List OpenAPI component schema names.** Returns the sorted list of schema names available under `GET /v1/schema/{name}`.

**Responses:** `200` → `string`[]

### `GET /v1/screenshot`

**Capture a HUD-free 3D viewport screenshot (h3d only).** Captures the next WebGL2 3D world frame without 2D HUD overlays and returns `image/jpeg` bytes (optional `maxWidth` and `quality` query parameters).

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `maxWidth` | `query` | `integer` (uint32) | No | Maximum image width in pixels (`64..=2560`, default `960`; aspect ratio preserved). |
| `quality` | `query` | `number` (float) | No | JPEG quality in `[0.1, 1.0]` (default `0.8`). |

### `GET /v1/selection`

Get currently selected entity GUID

**Responses:** `200` → [`SelectionView`](#selectionview)

### `GET /v1/self`

**Get local player vitals, pose, and status.** Returns current local player GUID, name, world position, outdoor map coordinates (when outdoors), heading, health/stamina/mana, pyreals, burden, combat mode, busy operation, confirmation, and navigation status.

**Responses:** `200` → [`SelfView`](#selfview)

### `GET /v1/self/component-targets`

Get saved component restock targets

**Responses:** `200` → [`ComponentTargets`](#componenttargets)

### `GET /v1/self/death-locations`

**Get recorded death locations.** Returns the last outdoor death location and recent death locations.

**Responses:** `200` → [`DeathLocationsView`](#deathlocationsview)

### `GET /v1/self/enchantments`

**Get active enchantments.** Returns active buffs, debuffs, and enchantment layers on the local player.

**Responses:** `200` → [`ResolvedEnchantments`](#resolvedenchantments) \| `null`

### `GET /v1/self/options`

**Get server-stored character options.** Returns all server-stored CharacterOption flags (e.g. IgnoreFellowshipRequests, AutoRepeatAttacks).

**Responses:** `200` → [`CharacterOptionsView`](#characteroptionsview)

### `GET /v1/self/recalls`

List available recall destinations

**Responses:** `200` → [`RecallDestination`](#recalldestination)[]

### `GET /v1/self/sheet`

**Get full character sheet.** Returns level, XP, attributes, vitals breakdown, skills, armor, resistances, vitae, and titles.

**Responses:** `200` → [`CharacterSheetView`](#charactersheetview) \| `null`

### `GET /v1/self/spells`

**Get known spells and cast target.** Returns known spell IDs and the active spell cast target GUID.

**Responses:** `200` → [`SpellbookView`](#spellbookview)

### `GET /v1/social`

Get fellowship, allegiance, friends, squelch, and contracts

**Responses:** `200` → [`SocialView`](#socialview)

### `GET /v1/trade`

Get active player-to-player trade state

**Responses:** `200` → [`TradeView`](#tradeview)

### `GET /v1/vendor`

Get currently open vendor inventory and rates

**Responses:** `200` → [`VendorView`](#vendorview) \| `null`

### `GET /v1/world/cells`

**Get resident indoor cell-portal topology.** Returns the indoor EnvCell connectivity graph (origins, visibility lists, and landblock-space doorway portal polygons/centers) for the player's current landblock or an optional decimal `landblock` ID.

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `landblock` | `query` | `integer` (uint32) \| `null` | No | Optional decimal landblock or EnvCell GUID; defaults to the player's current landblock. |

**Responses:** `200` → [`WorldCellsView`](#worldcellsview)

### `GET /v1/ws`

**Multiplexed WebSocket session for commands, queries, previews, and live event streams.** Upgrades to a JSON-frame WebSocket speaking `WsClientFrame` (client -&gt; server) and `WsServerFrame` (server -&gt; client) from `components.schemas`.

**Responses:** `101` — websocket upgrade

## Commands

All mutating actions are submitted to `POST /v1/command` wrapped in `{"command": { "kind": "...", ... }, "wait": ...}` (or sent over `WS /v1/ws` as a `command` frame).

### `select-character`

Enters the world with the character matching `guid` from character selection.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |

### `logout`

Logs the current character out to character selection.

No additional fields beyond `kind: "logout"`.

### `respond-confirmation`

Accepts or declines an active server confirmation dialog.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `accepted` | `boolean` | Yes | — |
| `requestId` | `integer` (uint64) | Yes | — |

### `chat`

Sends a say, tell, channel message, emote, or soul emote (`action.kind`).
 In h3d clients (including recipients), outdoor coordinates (`42.3N, 15.8E`) become clickable
 waypoints and `[Label](0xHEX)` becomes a clickable entity tag (plain text elsewhere).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`ChatCommandSpec`](#chatcommandspec) | Yes | — |

### `fellowship`

Manages fellowship creation, invites, leadership, openness, or leaving (`action.kind`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`FellowshipCommandSpec`](#fellowshipcommandspec) | Yes | — |

### `allegiance`

Queries allegiance info or swears/unswears allegiance (`action.kind`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`AllegianceCommandSpec`](#allegiancecommandspec) | Yes | — |

### `friends`

Adds or removes a friend (`action.kind`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`FriendsCommandSpec`](#friendscommandspec) | Yes | — |

### `squelch`

Adds or removes a squelch entry (`action.kind`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`SquelchCommandSpec`](#squelchcommandspec) | Yes | — |

### `corpse-consent`

Grants, revokes, or toggles incoming corpse consent permissions (`action.kind`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`CorpseConsentCommandSpec`](#corpseconsentcommandspec) | Yes | — |

### `abandon-contract`

Abandons an active quest contract by contract ID.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint32) | Yes | — |

### `set-component-targets`

Edits or clears saved restock targets for the named active character.
 Update or clear saved stock targets using the character GUID and item template WCIDs.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `changes` | [`ComponentTargetChanges`](#componenttargetchanges) | Yes | — |
| `character` | [`Guid`](#guid) | Yes | — |

### `set-character-option`

Updates one server-stored character preference flag (e.g. `IgnoreFellowshipRequests`, `AutoRepeatAttacks`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `option` | [`CharacterOption`](#characteroption) | Yes | — |
| `value` | `boolean` | Yes | — |

### `set-combat-mode`

Switches combat stance (`peace`, `melee`, `missile`, `magic`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `mode` | [`CombatModeSpec`](#combatmodespec) | Yes | — |

### `begin-combat`

Begins attacking `target` with the specified melee or missile `profile` (requires `melee` or `missile` combat mode).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `profile` | [`AttackProfileSpec`](#attackprofilespec) | Yes | — |
| `target` | [`Guid`](#guid) | Yes | — |

### `update-combat-profile`

Updates the active melee/missile attack height and power/accuracy profile.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `profile` | [`AttackProfileSpec`](#attackprofilespec) | Yes | — |

### `stop-combat`

Stops the current combat engagement.

No additional fields beyond `kind: "stop-combat"`.

### `cast-spell`

Casts `spellId` with `aim` (requires `magic` combat mode and a casting implement; use
 `POST /v1/preview` `spell-inspection` to verify readiness, components, mana, and range).
 With `wait.until = "settled"`, settles when spell invocation completes
 (`busy-operation-finished`); projectile flight, damage, and kill notifications arrive
 asynchronously via `entities_health` and `combat` events.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `aim` | [`SpellCastAim`](#spellcastaim) | Yes | — |
| `spellId` | `integer` (uint32) | Yes | — |

### `set-rest-posture`

Changes resting posture (`standing`, `crouching`, `sitting`, `lying`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `posture` | [`RestPostureSpec`](#restposturespec) | Yes | — |

### `cancel-rest-posture`

Cancels the current resting posture and stands up.

No additional fields beyond `kind: "cancel-rest-posture"`.

### `recall`

Initiates a recall spell to the specified `destination`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `destination` | [`RecallDestination`](#recalldestination) | Yes | — |

### `use-entity`

Uses a world entity (door, portal, chest, NPC, corpse, etc.).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `unrestricted` | `boolean` | No | When `true`, bypasses local client-side `useCapability` pre-checks and sends the use packet anyway (the game server still enforces actual rules). (default `false`) |

### `request-appraisal`

Requests server appraisal of `guid` (`factsOnly: true` refreshes background facts only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `factsOnly` | `boolean` | No | When true, fetches background facts only without inspector output. (default `false`) |
| `guid` | [`Guid`](#guid) | Yes | — |

### `query-health`

Requests a fresh health fraction update for creature `guid`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |

### `read-book-page`

Reads page `pageIndex` (0-based) from book `book`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `book` | [`Guid`](#guid) | Yes | — |
| `pageIndex` | `integer` (uint32) | Yes | — |

### `use-item`

Uses carried item `source`, optionally targeting `target` (e.g. healing kit, mana stone, lockpick).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `source` | [`Guid`](#guid) | Yes | — |
| `target` | [`Guid`](#guid) \| `null` | No | Default `null` |

### `salvage`

Salvages `items` using `tool` (or the first carried Ust when `tool` is omitted; use `POST /v1/preview` `salvage` first to check eligibility and pending appraisals).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `items` | [`Guid`](#guid)[] | Yes | — |
| `tool` | [`Guid`](#guid) \| `null` | No | Optional explicit Ust GUID; discovers the first carried Ust when omitted. (default `null`) |

### `inventory`

Performs an inventory mutation (pickup, move, equip, unequip, split, stack, drop, give) on `item` toward `target`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `item` | [`Guid`](#guid) | Yes | Source identity; container transfers also accept accessible external contents. |
| `target` | [`InventoryTarget`](#inventorytarget) | Yes | User-selected target identity or equipment location. |

### `apply-equipment-set`

Equips or clears a batch of equipment slots atomically.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `bindings` | [`EquipmentBindingSpec`](#equipmentbindingspec)[] | Yes | — |

### `auto-merge-container`

Automatically merges matching stackable items inside `container`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `container` | [`Guid`](#guid) | Yes | — |

### `close-container`

Closes an open world container (chest/corpse).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |

### `trade`

Performs a player-to-player trade action (`action.kind`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`TradeRequest`](#traderequest) | Yes | — |

### `vendor-trade`

Executes a buy/sell transaction against the open `vendor`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `buys` | [`VendorLineSpec`](#vendorlinespec)[] | No | Default `[]` |
| `sells` | [`Guid`](#guid)[] | No | Owned item GUIDs to sell (whole stacks). (default `[]`) |
| `vendor` | [`Guid`](#guid) | Yes | — |

### `steer`

Starts physics-safe local steering toward a goal (entity, point, or heading).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `goal` | [`LocalSteeringGoal`](#localsteeringgoal) | Yes | — |
| `maxDurationMs` | `integer` (uint32) \| `null` | No | Optional overall safety timeout in milliseconds. (default `null`) |
| `stuckTimeoutMs` | `integer` (uint32) | No | Fail with `Stuck` if distance fails to decrease by &gt;= 0.15m within this window. (default `2000`) |

### `stop-movement`

Immediately stops active local steering or drive movement.

No additional fields beyond `kind: "stop-movement"`.

### `drive-pulse`

Applies a bounded manual movement pulse that auto-expires after `durationMs`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `durationMs` | `integer` (uint32) | Yes | Pulse duration in milliseconds (clamped to `[50, 5_000]`). |
| `gait` | [`Gait`](#gait) | No | Default `"walk"` |
| `lateral` | [`LateralMotion`](#lateralmotion) \| `null` | No | Default `null` |
| `longitudinal` | [`LongitudinalMotion`](#longitudinalmotion) \| `null` | No | Default `null` |
| `turning` | [`Turn`](#turn) \| `null` | No | Default `null` |

### `snap-facing`

Immediately turns the character to face an explicit AC `heading` (radians; `0 = West`,
 `PI/2 = North`, `PI = East`, `3*PI/2 = South`, clockwise), a visible entity `target` GUID,
 or a `targetPosition`. Supply exactly one of `heading`, `target`, or `targetPosition`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `heading` | `number` (float) \| `null` | No | Explicit AC heading in radians (`0 = West`, `PI/2 = North`, clockwise). (default `null`) |
| `target` | [`Guid`](#guid) \| `null` | No | Visible entity GUID to turn toward. (default `null`) |
| `targetPosition` | [`WorldPosition`](#worldposition) \| `null` | No | World position to turn toward. (default `null`) |

### `jump-to`

Performs a retail-legal targeted jump to `target` (preserving current heading; indoor
 `landblockId` may be any resident cell or normalized landblock). When `power` is omitted,
 core auto-solves the lowest collision-verified arc and returns `accepted: false`,
 `outcome: rejected-unreachable` if unreachable. Sending `jump-to` while airborne returns
 `accepted: false`, `outcome: rejected-airborne` without interrupting an active jump. With
 `wait.until = "settled"`, waits for grounded touchdown, launch rejection, or interruption.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `normal` | [`Vector3`](#vector3) \| `null` | No | Optional walkable surface normal (e.g. from `raycast`); defaults to `(0, 0, 1)`. (default `null`) |
| `power` | `number` (float) \| `null` | No | Optional explicit jump power in `[0.001, 1.0]`; auto-solved when omitted. (default `null`) |
| `target` | [`WorldPosition`](#worldposition) | Yes | Target surface position (outdoor or indoor cell `WorldPosition`). |

### `set-selection`

Selects entity `guid` in the frontend UI, or clears selection when `null`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) \| `null` | No | — |

### `ui-print`

Prints a local-only styled message to the client's chat/log window.
 In h3d, outdoor coordinates (`42.3N, 15.8E`) become clickable waypoints and `[Label](0xHEX)`
 becomes a clickable entity tag (plain text in TUI).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `message` | `string` | Yes | Message text to display. In h3d, outdoor coordinates (e.g. `42.3N, 15.8E`) become clickable waypoint links and `[Label](0xHEX)` spans (1..=8 case-insensitive hex digits for a non-zero `u32`) become clickable entity selection tags. |
| `style` | [`UiPrintStyle`](#uiprintstyle) | No | Default `"info"` |

### `hud-toast`

Displays a transient HUD toast notification (h3d only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `cue` | [`HudAudioCue`](#hudaudiocue) \| `null` | No | Optional synthesized UI attention chime to play alongside this toast. |
| `level` | [`HudToastLevel`](#hudtoastlevel) | No | Default `"info"` |
| `message` | `string` | Yes | — |

### `hud-upsert-markers`

Upserts keyed 3D world-space overlay markers (rings, polylines, or entity callouts) with TTL (h3d only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `markers` | [`HudMarkerSpec`](#hudmarkerspec)[] | Yes | — |

### `hud-clear-markers`

Clears active 3D HUD markers (all markers when `namespace` is omitted/null) (h3d only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `namespace` | `string` \| `null` | No | Default `null` |

### `hud-set-waypoint`

Sets the active outdoor navigation waypoint on h3d's compass, minimap, and world map, or
 clears it when `waypoint` is `null` or omitted (h3d only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `waypoint` | [`HudWaypointInput`](#hudwaypointinput) \| `null` | No | Default `null` |

### `hud-set-status`

Sets the persistent text-only API status HUD panel in h3d, or clears and hides it when
 `content` is `null` or omitted (h3d only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `content` | `string` \| `null` | No | Basic markdown body (`**bold**`, `*italic*`, `__underline__`, `~~strikethrough~~`, `- ` bullets, `- [ ] ` / `- [x] ` checkboxes, `1. ` lists). Omit or pass `null` to clear and hide the panel. |
| `title` | `string` \| `null` | No | Optional single-line heading shown in the status panel header. |

### `hud-play-cue`

Plays a non-diegetic synthesized UI attention chime in h3d (respects mute and rate-limiting).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `cue` | [`HudAudioCue`](#hudaudiocue) | Yes | — |

## Previews

Dry-run checks submitted to `POST /v1/preview` without mutating world state or sending packets.

### `item-use-target`

Checks client-known targeting bitmasks, ownership, and location eligibility for using
 `source` on `target` (plus estimated lockpick success chance when applicable).
 Note: Asheron's Call crafting recipes are server-authoritative, so `eligible: true` does
 not confirm that a crafting recipe exists for the pair.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `source` | [`Guid`](#guid) | Yes | — |
| `target` | [`Guid`](#guid) | Yes | — |

### `salvage`

Previews salvaging `items` with `tool` (or the first carried Ust if omitted).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `items` | [`Guid`](#guid)[] | Yes | — |
| `tool` | [`Guid`](#guid) \| `null` | No | Default `null` |

### `vendor`

Previews a vendor buy/sell transaction against the currently open vendor.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `buys` | [`VendorLineSpec`](#vendorlinespec)[] | No | Default `[]` |
| `fill` | [`VendorFillOptions`](#vendorfilloptions) \| `null` | No | Top up the draft from the active character's saved component targets. |
| `sells` | [`Guid`](#guid)[] | No | Owned item GUIDs to sell (whole stacks). (default `[]`) |
| `vendor` | [`Guid`](#guid) | Yes | — |

### `spell-inspection`

Evaluates castability, components, mana cost, and range for `spellId`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `spellId` | `integer` (uint32) | Yes | — |

### `raycast`

Casts up to 64 finite rays against static world geometry (terrain, dungeon shells, and in
 h3d static objects such as stairs/pillars/rocks). Set `includeDynamicDoors: true` to also
 test occlusion against solid closed dynamic doors (`category == door && blocksMovement`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `includeDynamicDoors` | `boolean` | No | When `true`, also tests ray occlusion against solid closed dynamic doors. (default `false`) |
| `rays` | [`RaycastSpec`](#raycastspec)[] | Yes | — |

### `sphere-sweep`

Sweeps a collision sphere from `from` (defaults to player position + 0.5m) to `to` against static world geometry (terrain, shells, and in h3d static objects; excludes dynamic doors).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `from` | [`WorldPosition`](#worldposition) \| `null` | No | Default `null` |
| `radius` | `number` (float) \| `null` | No | Sphere radius in meters (default `0.35`; must be finite and in `(0.01, 5.0]`). (default `null`) |
| `to` | [`WorldPosition`](#worldposition) | Yes | — |

### `outdoor-coords`

Converts between printed AC outdoor map coordinates (e.g. `"42.3N, 15.8E"`) and a
 `WorldPosition`, sampling exact terrain `z` when the target landblock is resident.
 Provide exactly one of `coords` or `position`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `coords` | `string` \| `null` | No | Printed AC outdoor map coordinates (e.g. `"42.3N, 15.8E"` or `"12.5S 8.2W"`). (default `null`) |
| `position` | [`WorldPosition`](#worldposition) \| `null` | No | Outdoor `WorldPosition` to convert to AC map coordinates. (default `null`) |

### `jump-to`

Simulates a collision-backed targeted jump to `target` (auto-solving power when omitted).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `includeTrajectory` | `boolean` | No | When `true`, returns sampled `WorldPosition` points along the collision-simulated trajectory. (default `false`) |
| `normal` | [`Vector3`](#vector3) \| `null` | No | Optional walkable surface normal (e.g. from `raycast`); defaults to `(0, 0, 1)`. (default `null`) |
| `power` | `number` (float) \| `null` | No | Optional explicit jump power in `[0.001, 1.0]`; when omitted, auto-solves the lowest verified arc. (default `null`) |
| `target` | [`WorldPosition`](#worldposition) | Yes | Target surface position (outdoor or indoor cell `WorldPosition`). |

### Preview response shapes (`ApiPreviewResponse`)

Every preview response is discriminated by `"kind"` matching its request kind.

#### `item-use-target`

Fields from [`ItemUseTargetPreview`](#itemusetargetpreview) alongside `kind: "item-use-target"`.
#### `salvage`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outcome` | [`SalvagePreview`](#salvagepreview) | Yes | — |
#### `vendor`

Fields from [`VendorPreviewView`](#vendorpreviewview) alongside `kind: "vendor"`.
#### `spell-inspection`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outcome` | [`SpellInspectionPreview`](#spellinspectionpreview) | Yes | — |
#### `raycast`

Fields from [`RaycastPreview`](#raycastpreview) alongside `kind: "raycast"`.
#### `sphere-sweep`

Fields from [`SphereSweepPreview`](#spheresweeppreview) alongside `kind: "sphere-sweep"`.
#### `outdoor-coords`

Fields from [`OutdoorCoordsPreview`](#outdoorcoordspreview) alongside `kind: "outdoor-coords"`.
#### `jump-to`

Fields from [`JumpToPreview`](#jumptopreview) alongside `kind: "jump-to"`.

## Events

Delivered in order via `GET /v1/events?since=<seq>&waitMs=<ms>` or subscribed over `WS /v1/ws`.

**Event topics (`ApiEventTopic`):** `lifecycle`, `busy`, `confirmations`, `errors`, `vitals`, `enchantments`, `spellbook`, `character_sheet`, `entities_lifecycle`, `entities_facts`, `entities_health`, `appraisal`, `combat`, `magic`, `crafting`, `inventory`, `trade`, `vendor`, `chat`, `social`, `movement`, `selection`, `hud`, `automation`

### `lifecycle-changed`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `lifecycle` | [`LifecyclePhaseView`](#lifecyclephaseview) | Yes | — |

### `busy-state-changed`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `busy` | [`BusyOperationKind`](#busyoperationkind) \| `null` | No | — |

### `busy-operation-finished`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `error` | `string` \| `null` | No | — |
| `operation` | [`BusyOperationKind`](#busyoperationkind) | Yes | — |
| `succeeded` | `boolean` | Yes | — |
| `timedOut` | `boolean` | Yes | — |

### `confirmation-changed`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `confirmation` | [`ConfirmationView`](#confirmationview) \| `null` | No | — |

### `error-notice`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `message` | `string` | Yes | — |
| `source` | `string` | Yes | — |

### `vitals-updated`

No additional fields beyond `kind: "vitals-updated"`.

### `enchantments-updated`

No additional fields beyond `kind: "enchantments-updated"`.

### `spellbook-updated`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `spellIds` | `integer` (uint32)[] | Yes | — |

### `character-sheet-updated`

No additional fields beyond `kind: "character-sheet-updated"`.

### `entity-spawned`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `name` | `string` | Yes | — |
| `wcid` | `integer` (uint32) \| `null` | No | — |

### `entity-despawned`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |

### `entity-facts-changed`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `removed` | [`Guid`](#guid)[] | Yes | — |
| `upserted` | [`Guid`](#guid)[] | Yes | — |

### `entity-health-updated`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `healthFraction` | `number` (float) | Yes | — |

### `appraisal-completed`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `factsOnly` | `boolean` | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `inspection` | [`ObjectInspectionView`](#objectinspectionview) \| `null` | No | — |
| `reason` | `string` \| `null` | No | — |
| `status` | [`AppraisalStatus`](#appraisalstatus) | Yes | — |

### `combat-mode-updated`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `mode` | `string` | Yes | — |

### `combat-feedback`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `detail` | [`CombatFeedbackDetail`](#combatfeedbackdetail) | Yes | — |

### `combat-status-updated`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `state` | [`ClientCombatControlState`](#clientcombatcontrolstate) | Yes | — |
| `target` | [`Guid`](#guid) \| `null` | No | — |

### `spell-cast-target-updated`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `target` | [`Guid`](#guid) \| `null` | No | — |

### `item-use-finished`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outcome` | [`ItemUseCompletionView`](#itemusecompletionview) | Yes | — |
| `sequence` | `integer` (uint32) | Yes | — |

### `salvage-submitted`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outcome` | [`SalvageSubmitOutcomeView`](#salvagesubmitoutcomeview) | Yes | — |
| `sequence` | `integer` (uint32) | Yes | — |

### `auto-merge-finished`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outcome` | [`AutoMergeOutcome`](#automergeoutcome) | Yes | — |

### `trade-updated`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `trade` | [`TradeView`](#tradeview) | Yes | — |

### `vendor-updated`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `vendor` | [`VendorView`](#vendorview) \| `null` | No | — |

### `vendor-trade-finished`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `result` | [`VendorTradeResultView`](#vendortraderesultview) | Yes | — |

### `chat`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `channel` | `string` | Yes | — |
| `message` | `string` | Yes | — |
| `speaker` | [`EventSpeaker`](#eventspeaker) \| `null` | No | — |

### `tell`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `message` | `string` | Yes | — |
| `speaker` | [`EventSpeaker`](#eventspeaker) | Yes | — |

### `channel-message`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `channel` | [`ChatChannelKind`](#chatchannelkind) | Yes | — |
| `message` | `string` | Yes | — |
| `speaker` | [`EventSpeaker`](#eventspeaker) | Yes | — |

### `social-updated`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `section` | `string` | Yes | — |

### `navigation-finished`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `finished` | [`LocalNavigationFinished`](#localnavigationfinished) | Yes | — |

### `jump-finished`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `finished` | [`TargetedJumpFinished`](#targetedjumpfinished) | Yes | — |

### `teleport-started`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `sequence` | `integer` (uint16) | Yes | — |

### `forced-reposition`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `position` | [`WorldPosition`](#worldposition) | Yes | — |

### `selection-changed`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) \| `null` | No | — |

### `waypoint-changed`

Emitted on `hud` when h3d's active outdoor navigation waypoint changes or is cleared.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `waypoint` | [`HudWaypointView`](#hudwaypointview) \| `null` | No | — |

### `status-changed`

Emitted on `hud` when h3d's persistent API status HUD panel changes or is cleared.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `status` | [`HudStatusPanel`](#hudstatuspanel) \| `null` | No | — |

### `automation-paused-changed`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `paused` | `boolean` | Yes | — |

### `user-message`

Local message sent by the user to Live API clients via `/api say` or `/bot`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `text` | `string` | Yes | — |

## WebSocket protocol

Connect to `WS /v1/ws` to subscribe to event topics, multiplex queries and commands, and receive optional throttled motion frames.

### Client frames (`WsClientFrame`)

#### `frame`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint64) | Yes | — |
| `kind` | `"query"` | Yes | — |
| `query` | [`ApiQuery`](#websocket-queries) | Yes | — |

#### `frame`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint64) | Yes | — |
| `kind` | `"preview"` | Yes | — |
| `preview` | [`ApiPreviewRequest`](#previews) | Yes | — |

#### `frame`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `command` | [`ApiCommand`](#commands) | Yes | — |
| `id` | `integer` (uint64) | Yes | — |
| `kind` | `"command"` | Yes | — |
| `wait` | [`WaitPolicy`](#waitpolicy) | No | Default `{"timeoutMs":10000,"until":"accepted"}` |

#### `frame`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint64) | Yes | — |
| `includeMotionHz` | `integer` (uint8) \| `null` | No | Optional live throttled motion feed rate in Hz (1..=15); never stored in the ring buffer. (default `null`) |
| `kind` | `"subscribe"` | Yes | — |
| `since` | `integer` (uint64) \| `null` | No | Optional starting sequence cursor for catch-up replay from the ring buffer. (default `null`) |
| `topics` | [`ApiEventTopic`](#apieventtopic)[] | No | Empty subscribes to all semantic topics. (default `[]`) |

### Server frames (`WsServerFrame`)

#### `frame` — Reply correlated to a client `query`, `preview`, `command`, or `subscribe` frame. `result` matches the corresponding REST response shape, or `{ "subscribed": [...], "latestEventSeq": u64, "nextSeq": u64, "replayed": usize, "droppedBefore": u64 \| null }` for `subscribe`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint64) | Yes | — |
| `kind` | `"response"` | Yes | — |
| `result` | `any` | Yes | — |

#### `frame`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `error` | [`ApiError`](#apierror) | Yes | — |
| `id` | `integer` (uint64) | Yes | — |
| `kind` | `"error"` | Yes | — |

#### `frame`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `envelope` | [`ApiEventEnvelope`](#apieventenvelope) | Yes | — |
| `kind` | `"event"` | Yes | — |

#### `frame`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `kind` | `"motion"` | Yes | — |
| `motion` | [`MotionEventFrame`](#motioneventframe) | Yes | — |

## WebSocket queries

Query kinds accepted inside a WebSocket `query` frame (`ApiQuery`):

### `info`

No additional fields beyond `kind: "info"`.

### `characters`

No additional fields beyond `kind: "characters"`.

### `self-state`

No additional fields beyond `kind: "self-state"`.

### `character-sheet`

No additional fields beyond `kind: "character-sheet"`.

### `enchantments`

No additional fields beyond `kind: "enchantments"`.

### `spellbook`

No additional fields beyond `kind: "spellbook"`.

### `recalls`

No additional fields beyond `kind: "recalls"`.

### `character-options`

No additional fields beyond `kind: "character-options"`.

### `component-targets`

No additional fields beyond `kind: "component-targets"`.

### `death-locations`

No additional fields beyond `kind: "death-locations"`.

### `entities`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `filter` | [`EntityFilter`](#entityfilter) | No | Default `{"category":null,"container":null,"includeFacts":false,"limit":null,"maxDistance":null,"name":null,"wcid":null}` |

### `entity-detail`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `includeProperties` | `boolean` | No | Default `false` |

### `inventory`

No additional fields beyond `kind: "inventory"`.

### `equipment`

No additional fields beyond `kind: "equipment"`.

### `combat`

No additional fields beyond `kind: "combat"`.

### `trade`

No additional fields beyond `kind: "trade"`.

### `vendor`

No additional fields beyond `kind: "vendor"`.

### `social`

No additional fields beyond `kind: "social"`.

### `selection`

No additional fields beyond `kind: "selection"`.

### `waypoint`

No additional fields beyond `kind: "waypoint"`.

### `world-cells`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `landblock` | [`Guid`](#guid) \| `null` | No | Default `null` |

### `content-spells`

Spell list selectors shared by all Live API transports.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `ids` | `integer` (uint32)[] \| `null` | No | Restrict results to these spell IDs. |
| `include` | [`SpellInclude`](#spellinclude) \| `null` | No | Include the active character's effective formula. |
| `known` | `boolean` | No | Restrict results to spells known by the active character. (default `false`) |
| `school` | `string` \| `null` | No | Case-insensitive magic school substring. |
| `search` | `string` \| `null` | No | Case-insensitive spell name substring. |

### `content-spell`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint32) | Yes | — |
| `include` | [`SpellInclude`](#spellinclude) \| `null` | No | Default `null` |

### `content-spell-components`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `search` | `string` \| `null` | No | Default `null` |

### `content-skills`

No additional fields beyond `kind: "content-skills"`.

## Schemas

### AffectedStat

The direct stat/property heading affected by a modifier.

- `attribute`
  Fields: `key`: `integer` (uint32)
- `vital`
  Fields: `key`: `integer` (uint32)
- `skill`
  Fields: `key`: `integer` (uint32)
- `resistance`
  Fields: `key`: [`ResistanceStat`](#resistancestat)
- `intProperty`
  Fields: `key`: `integer` (uint32)
- `floatProperty`
  Fields: `key`: `integer` (uint32)
- `armor`
- `damage`
- `damageVariance`
- `other`: Preserve effects whose modifier cannot yet be assigned to a typed heading.
  Fields: `key`: `any`[]

### AllegianceCommandSpec

- `query`
- `swear`
  Fields: `target`: [`Guid`](#guid)
- `unswear`
  Fields: `target`: [`Guid`](#guid)

### AllegianceMemberView

One member entry in an allegiance hierarchy.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `contributedXp` | `integer` (uint32) | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `level` | `integer` (uint32) \| `null` | No | — |
| `name` | `string` | Yes | — |
| `online` | `boolean` | Yes | — |
| `rank` | `integer` (uint16) | Yes | — |
| `title` | `string` \| `null` | No | — |

### AllegianceProfileView

Resolved allegiance hierarchy profile (`AllegianceView.profile`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `directVassals` | [`AllegianceMemberView`](#allegiancememberview)[] | Yes | — |
| `monarch` | [`AllegianceMemberView`](#allegiancememberview) \| `null` | No | — |
| `name` | `string` | Yes | — |
| `patron` | [`AllegianceMemberView`](#allegiancememberview) \| `null` | No | — |
| `rank` | `integer` (uint32) | Yes | — |
| `self` | [`AllegianceMemberView`](#allegiancememberview) \| `null` | No | — |
| `totalDescendants` | `integer` (uint32) | Yes | — |
| `totalMembers` | `integer` (uint32) | Yes | — |

### AllegianceView

Current allegiance snapshot (`SocialView.allegiance`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `canSwear` | `boolean` | Yes | — |
| `playerGuid` | [`Guid`](#guid) \| `null` | No | — |
| `profile` | [`AllegianceProfileView`](#allegianceprofileview) \| `null` | No | — |
| `refreshing` | `boolean` | Yes | — |

### ApiError

Structured API error returned by `LiveApiEngine`, REST routes, WebSocket responses, and V8 ops.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `code` | [`ApiErrorCode`](#apierrorcode) | Yes | — |
| `message` | `string` | Yes | — |

### ApiErrorCode

**Values:** `"forbidden_origin"`, `"forbidden_host"`, `"automation_paused"`, `"unsupported_capability"`, `"not_in_world"`, `"invalid_lifecycle_state"`, `"not_found"`, `"busy"`, `"invalid_request"`, `"timeout"`, `"runtime_unavailable"`, `"internal"`

### ApiEventEnvelope

Ordered event envelope returned by `GET /v1/events` and pushed on `WS /v1/ws`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `event` | [`ApiEvent`](#events) | Yes | — |
| `seq` | `integer` (uint64) | Yes | — |
| `timestampMs` | `integer` (uint64) | Yes | — |
| `topic` | [`ApiEventTopic`](#apieventtopic) | Yes | — |

### ApiEventTopic

Subscription topics for `GET /v1/events` and `WS /v1/ws`.

**Values:** `"lifecycle"`, `"busy"`, `"confirmations"`, `"errors"`, `"vitals"`, `"enchantments"`, `"spellbook"`, `"character_sheet"`, `"entities_lifecycle"`, `"entities_facts"`, `"entities_health"`, `"appraisal"`, `"combat"`, `"magic"`, `"crafting"`, `"inventory"`, `"trade"`, `"vendor"`, `"chat"`, `"social"`, `"movement"`, `"selection"`, `"hud"`, `"automation"`

### ApiInfo

Top-level metadata returned by `GET /v1/info`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `accountName` | `string` | Yes | — |
| `apiVersion` | `string` | Yes | — |
| `automationPaused` | `boolean` | Yes | — |
| `capabilities` | `string`[] | Yes | — |
| `characterGuid` | [`Guid`](#guid) \| `null` | No | — |
| `characterName` | `string` \| `null` | No | — |
| `client` | `string` | Yes | — |
| `entityCollisionEnabled` | `boolean` | Yes | Whether physical dynamic-entity obstruction (doors/creatures) is active for local movement. |
| `latestEventSeq` | `integer` (uint64) | Yes | — |
| `lifecycle` | [`LifecyclePhase`](#lifecyclephase) | Yes | Coarse lifecycle phase string (`"in-world"`, `"portal-space"`, etc.), unified with discovery records. |
| `lifecycleDetail` | [`LifecyclePhaseView`](#lifecyclephaseview) | Yes | Full tagged lifecycle payload carrying phase-specific metadata (e.g. character slots or portal cause). |
| `worldGeneration` | `integer` (uint64) | Yes | — |
| `worldName` | `string` \| `null` | No | — |

### AppraisalOutcome

Settlement outcome of `request-appraisal`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `factsOnly` | `boolean` | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `inspection` | [`ObjectInspectionView`](#objectinspectionview) \| `null` | No | — |
| `reason` | `string` \| `null` | No | — |
| `status` | [`AppraisalStatus`](#appraisalstatus) | Yes | — |

### AppraisalStatus

Flattened outcome status of an appraisal (`request-appraisal` / `AppraisalCompleted`).

- `"facts-only"` — Facts-only appraisal settled without requesting full object inspection.
- `"ready"` — Full object inspection snapshot is attached in `inspection`.
- `"rejected"` — Server rejected the appraisal request.
- `"missing"` — Target entity or vendor item no longer resolves.
- `"unavailable"` — Disclosed facts could not be interpreted (details in `reason`).

### AttackHeightSpec

**Values:** `"low"`, `"medium"`, `"high"`

### AttackProfileSpec

- `melee`
  Fields: `height`: [`AttackHeightSpec`](#attackheightspec), `power`: `number` (float)
- `missile`
  Fields: `accuracy`: `number` (float), `height`: [`AttackHeightSpec`](#attackheightspec)

### AttributeBreakdownView

Detailed modifier breakdown for an attribute.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `finalization` | [`StatFinalizationView`](#statfinalizationview) | Yes | — |
| `modifiers` | [`ModifierBreakdownView`](#modifierbreakdownview) | Yes | — |

### AttributeFormulaBreakdownView

Evaluated sum-of-attributes formula contributing to a vital or skill.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `baseBeforeRounding` | `number` (float) | Yes | — |
| `baseResult` | `integer` (uint32) | Yes | — |
| `divisor` | `integer` (uint32) | Yes | — |
| `effectiveBeforeRounding` | `number` (float) | Yes | — |
| `effectiveResult` | `integer` (uint32) | Yes | — |
| `first` | [`FormulaAttributeInputView`](#formulaattributeinputview) | Yes | — |
| `second` | [`FormulaAttributeInputView`](#formulaattributeinputview) \| `null` | No | — |

### AttributeType

**Values:** `"StrengthAttr"`, `"EnduranceAttr"`, `"QuicknessAttr"`, `"CoordinationAttr"`, `"FocusAttr"`, `"SelfAttr"`

### AutoMergeOutcome

Settlement outcome of `auto-merge-container`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `changed` | `boolean` \| `null` | No | Present when `status == "completed"`; distinguishes a no-op from transfers freeing zero slots. |
| `reason` | `string` \| `null` | No | Present when `status` is `"rejected"` or `"stopped"`. |
| `removedItems` | [`RemovedInventoryItemView`](#removedinventoryitemview)[] | No | Merged source stacks removed from inventory during this merge (`settled` command response). (default `[]`) |
| `slotsFreed` | `integer` (uint32) | Yes | — |
| `status` | [`AutoMergeStatus`](#automergestatus) | Yes | — |
| `updatedItems` | [`InventoryItemDeltaView`](#inventoryitemdeltaview)[] | No | Surviving stacks whose quantity changed during this merge (`settled` command response). (default `[]`) |

### AutoMergeStatus

Terminal status of `auto-merge-container` / `ApiEvent::AutoMergeFinished`.

**Values:** `"completed"`, `"rejected"`, `"stopped"`

### BusyOperationKind

- `"use"` \| `"use-with-target"` \| `"spell-cast"` \| `"buy"` \| `"sell"`
- `"housing-purchase"` — Purchase reconciled from item consumption and matching ownership.
- `"housing-maintenance"` — Maintenance reconciled from item consumption and matching credited progress.
- `"housing-management"` — Serialized implicit-home administration; abandonment also removes the deed.

### BusyOperationOutcome

Settlement outcome of a busy operation (`use-entity`, `cast-spell`, `recall`, `salvage`, etc.).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `error` | `string` \| `null` | No | — |
| `openedContainer` | `boolean` \| `null` | No | Present when `use-entity` targeted a closed world container (chest or corpse): `true` if the container opened (`InventoryView.openWorldContainer == guid`), `false` if the server refused or did not open it. |
| `operation` | [`BusyOperationKind`](#busyoperationkind) | Yes | — |
| `succeeded` | `boolean` | Yes | — |
| `teleported` | `boolean` \| `null` | No | — |
| `timedOut` | `boolean` | Yes | — |

### CellPortalView

One portal connecting an indoor EnvCell to an adjacent cell or the outdoor surface.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `center` | [`Vector3`](#vector3) | Yes | Geometric centroid of the portal aperture polygon in landblock-local coordinates. |
| `dropHeight` | `number` (float) \| `null` | No | Downward vertical drop distance in meters when `traversal == "drop"`, allowing callers to distinguish safe short hops from tall pit drops. Omitted for `"walk"` and `"none"`. |
| `floorCenter` | [`Vector3`](#vector3) | Yes | Walkable threshold point projected onto the doorway sill (`center.x`, `center.y`, `minZ + 0.15`). |
| `height` | `number` (float) | Yes | Vertical height span (`maxZ - minZ`) of the portal aperture in meters. |
| `isOutdoor` | `boolean` | Yes | True when this doorway exits to the outdoor landblock surface (`otherCellId` is `null`). |
| `minZ` | `number` (float) | Yes | Minimum Z elevation among the portal aperture vertices (sill elevation). |
| `otherCellId` | [`Guid`](#guid) \| `null` | No | Target indoor EnvCell GUID in the same landblock, or `null` when `isOutdoor` is `true`. |
| `traversal` | [`PortalTraversalKind`](#portaltraversalkind) | Yes | Derived traversal classification (`"walk"`, `"drop"`, or `"none"`) combining aperture dimensions with floor-continuity probing in the resident collision scene. |
| `vertices` | [`Vector3`](#vector3)[] | Yes | Ordered doorway polygon corners in landblock-local coordinates. |
| `walkable` | `boolean` | Yes | True strictly when `traversal == "walk"` (continuous floor within step-up/step-down tolerance so `steer` can cross without hitting ledge edge protection). Drop-offs (`"drop"`), windows, transom slivers, and ceiling shafts report `false`. |
| `width` | `number` (float) | Yes | Maximum horizontal width span of the portal aperture in meters. |

### CellTopologyView

One indoor EnvCell's origin, visibility links, and doorway portals (`GET /v1/world/cells`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `cellId` | [`Guid`](#guid) | Yes | — |
| `origin` | [`Vector3`](#vector3) | Yes | — |
| `portals` | [`CellPortalView`](#cellportalview)[] | Yes | — |
| `seenOutside` | `boolean` | Yes | — |
| `visibleCells` | [`Guid`](#guid)[] | Yes | — |

### CharacterAttributeView

One primary character attribute (`CharacterSheetView.attributes`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `attrType` | [`AttributeType`](#attributetype) | Yes | — |
| `base` | `integer` (uint32) | Yes | — |
| `breakdown` | [`AttributeBreakdownView`](#attributebreakdownview) | Yes | — |
| `current` | `integer` (uint32) | Yes | — |
| `nextRankXp` | `integer` (uint32) \| `null` | No | — |
| `ranks` | `integer` (uint32) | Yes | — |
| `spentXp` | `integer` (uint32) | Yes | — |
| `start` | `integer` (uint32) | Yes | — |

### CharacterInfo

Complete character-information facts for the active player.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `ageSeconds` | `integer` (uint32) \| `null` | No | Total played age in seconds, when reported by the server. |
| `augmentations` | [`StandardAugmentationEntry`](#standardaugmentationentry)[] | Yes | — |
| `chessRank` | `integer` (int32) | Yes | Chess rating (`PropertyInt::ChessRank`, defaulting to `DEFAULT_CHESS_RANK`). |
| `creationTimestamp` | `integer` (uint32) \| `null` | No | Unix timestamp (seconds) when the character was created, when reported by the server. |
| `deaths` | `integer` (uint32) | Yes | Total recorded character deaths. |
| `endurance` | [`EnduranceRating`](#endurancerating) | Yes | Qualitative resistance and regeneration ratings derived from Strength and Endurance. |
| `enlightenment` | `integer` (uint32) | Yes | Enlightenment rank count. |
| `fishingSkill` | `integer` (int32) | Yes | Legacy fishing skill (`PropertyInt::FakeFishingSkill`). |
| `luminanceAugmentations` | [`LuminanceAugmentationEntry`](#luminanceaugmentationentry)[] | Yes | — |
| `masteries` | [`CharacterMasteries`](#charactermasteries) | Yes | — |

### CharacterLevelInfo

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `availableLuminance` | `string` | Yes | — |
| `currentXp` | `string` | Yes | — |
| `level` | `integer` (uint32) | Yes | — |
| `nextLevelXp` | `string` | Yes | — |
| `unspentSkillPoints` | `integer` (uint32) | Yes | — |
| `unspentXp` | `string` | Yes | — |
| `xpForNextLevel` | `string` | Yes | — |
| `xpIntoLevel` | `string` | Yes | — |

### CharacterMasteries

Character mastery slots.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `melee` | [`MeleeMastery`](#meleemastery) \| `null` | No | — |
| `ranged` | [`RangedMastery`](#rangedmastery) \| `null` | No | — |
| `summoning` | [`SummoningMastery`](#summoningmastery) \| `null` | No | — |

### CharacterOption

**Values:** `"AutoRepeatAttacks"`, `"IgnoreAllegianceRequests"`, `"IgnoreFellowshipRequests"`, `"IgnoreAllTradeRequests"`, `"DisableMostWeatherEffects"`, `"AlwaysDaylightOutdoors"`, `"LetOtherPlayersGiveYouItems"`, `"KeepCombatTargetsInView"`, `"Display3dTooltips"`, `"AttemptToDeceiveOtherPlayers"`, `"RunAsDefaultMovement"`, `"StayInChatModeAfterSendingMessage"`, `"AdvancedCombatInterface"`, `"AutoTarget"`, `"VividTargetingIndicator"`, `"ShareFellowshipExpAndLuminance"`, `"AcceptCorpseLootingPermissions"`, `"ShareFellowshipLoot"`, `"AutomaticallyAcceptFellowshipRequests"`, `"SideBySideVitals"`, `"ShowCoordinatesByTheRadar"`, `"DisplaySpellDurations"`, `"DisableHouseRestrictionEffects"`, `"DragItemToPlayerOpensTrade"`, `"ShowAllegianceLogons"`, `"UseChargeAttack"`, `"UseCraftingChanceOfSuccessDialog"`, `"ListenToAllegianceChat"`, `"AllowOthersToSeeYourDateOfBirth"`, `"AllowOthersToSeeYourAge"`, `"AllowOthersToSeeYourChessRank"`, `"AllowOthersToSeeYourFishingSkill"`, `"AllowOthersToSeeYourNumberOfDeaths"`, `"DisplayTimestamps"`, `"SalvageMultipleMaterialsAtOnce"`, `"ListenToGeneralChat"`, `"ListenToTradeChat"`, `"ListenToLFGChat"`, `"ListenToRoleplayChat"`, `"AppearOffline"`, `"AllowOthersToSeeYourNumberOfTitles"`, `"UseMainPackAsDefaultForPickingUpItems"`, `"LeadMissileTargets"`, `"UseFastMissiles"`, `"FilterLanguage"`, `"ConfirmUseOfRareGems"`, `"ListenToSocietyChat"`, `"ShowYourHelmOrHeadGear"`, `"DisableDistanceFog"`, `"UseMouseTurning"`, `"ShowYourCloak"`, `"LockUI"`, `"ListenToPKDeathMessages"`, `"CharacterOptions1Default"`, `"CharacterOptions2Default"`

### CharacterOptionsView

Server-stored character preference flags (`GET /v1/self/options`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `options` | map of `boolean` | Yes | Boolean value of every server-stored `CharacterOption` (keys match `set-character-option`). |
| `options1Mask` | `integer` (uint32) | Yes | Raw `CharacterOptions1` bitmask from `PlayerDescription`. |
| `options2Mask` | `integer` (uint32) | Yes | Raw `CharacterOptions2` bitmask from `PlayerDescription`. |

### CharacterSheetView

Complete character sheet snapshot (`GET /v1/self/sheet`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `armor` | `integer` (int32) | Yes | — |
| `attributes` | [`CharacterAttributeView`](#characterattributeview)[] | Yes | — |
| `character` | [`Guid`](#guid) | Yes | — |
| `guardedTargets` | [`StatTargetView`](#stattargetview)[] | Yes | — |
| `info` | [`CharacterInfo`](#characterinfo) | Yes | — |
| `level` | [`CharacterLevelInfo`](#characterlevelinfo) | Yes | — |
| `maximumLuminance` | `string` \| `null` | No | Maximum luminance capacity as a decimal string when known. |
| `name` | `string` \| `null` | No | — |
| `resistances` | [`Resistances`](#resistances) | Yes | — |
| `skills` | [`CharacterSkillView`](#characterskillview)[] | Yes | — |
| `title` | `string` \| `null` | No | — |
| `titleSelection` | [`ClientCharacterTitleSelection`](#clientcharactertitleselection) \| `null` | No | — |
| `vitae` | `number` (float) | Yes | — |
| `vitals` | [`CharacterVitalView`](#charactervitalview)[] | Yes | — |

### CharacterSkillView

One character skill row (`CharacterSheetView.skills`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `availableInEor` | `boolean` | Yes | — |
| `description` | `string` \| `null` | No | — |
| `stat` | [`SkillStatView`](#skillstatview) | Yes | — |

### CharacterSpellFormulaView

Effective spell formula bound to the character used to evaluate it.

- `pending`
- `ready`
  Fields: `components`: `integer` (uint32)[], `ingredients`: [`SpellIngredientView`](#spellingredientview)[] \| `null`
- `failed`
  Fields: `detail`: `string`

### CharacterVitalView

One character vital pool (`CharacterSheetView.vitals`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `base` | `integer` (uint32) | Yes | — |
| `breakdown` | [`VitalBreakdownView`](#vitalbreakdownview) | Yes | — |
| `buffedMax` | `integer` (uint32) | Yes | — |
| `current` | `integer` (uint32) | Yes | — |
| `nextRankXp` | `integer` (uint32) \| `null` | No | — |
| `ranks` | `integer` (uint32) | Yes | — |
| `spentXp` | `integer` (uint32) | Yes | — |
| `start` | `integer` (uint32) | Yes | — |
| `vitalType` | [`VitalType`](#vitaltype) | Yes | — |

### ChatChannelDestination

Sendable channel destinations; notifications and unknown receive IDs cannot be submitted.

**Values:** `"fellowship"`, `"allegiance"`, `"allegiance-broadcast"`, `"vassals"`, `"patron"`, `"monarch"`, `"co-vassals"`, `"general"`, `"trade"`, `"lfg"`, `"roleplay"`, `"society"`, `"olthoi"`

### ChatChannelKind

- `"fellowship"` \| `"allegiance"` \| `"vassals"` \| `"patron"` \| `"monarch"` \| `"co-vassals"` \| `"general"` \| `"trade"` \| `"lfg"` \| `"roleplay"` \| `"society"` \| `"society-eldrytch-web"` \| `"society-radiant-blood"` \| `"olthoi"` \| `"unknown"`
- `"fellowship-broadcast"` — Receive-only fellowship notification, distinct from ordinary party conversation.
- `"allegiance-broadcast"` — Privileged legacy broadcast, distinct from the ordinary Turbine allegiance room.
- `"society-celestial-hand"` — Specific society identities remain observable even when ACE sends generic Society type.

### ChatCommandSpec

Outgoing in-game chat action. In h3d clients (including recipients), outdoor coordinates
 (e.g. `42.3N, 15.8E`) render as clickable waypoints and `[Label](0xHEX)` spans (1..=8
 case-insensitive hex digits for a non-zero `u32`) render as clickable entity selection tags;
 other clients display plain text.

- `say`
  Fields: `message`: `string`
- `tell`
  Fields: `message`: `string`, `target`: [`ChatTellTarget`](#chattelltarget)
- `channel`
  Fields: `channel`: [`ChatChannelDestination`](#chatchanneldestination), `message`: `string`
- `emote`
  Fields: `message`: `string`
- `soul-emote`: Triggers an animated retail soul emote (e.g. `wave`, `stretch`, `nod`). Requires `peace` combat mode; rejected with `invalid_request` while in melee/missile/magic stance.
  Fields: `token`: `string`

### ChatSpeakerKind

Authoritative speaker category derived from the protocol sender GUID when available.

**Values:** `"player"`, `"non-player"`, `"unknown"`

### ChatTellTarget

Address carried by a tell intent; NPC identity must survive selection changes and replies.

- `player`: Player names support long-distance communication through the Tell action.
  Fields: `name`: `string`
- `npc`: NPC display name is retained for previews/logging; only the entity ID controls routing.
  Fields: `guid`: [`Guid`](#guid), `name`: `string`

### ClientCharacterSummary

Existing-character identity needed by the first-cut selection screen.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `deleteTime` | `integer` (uint32) | Yes | Server deletion timestamp; zero denotes an active character. |
| `guid` | [`Guid`](#guid) | Yes | Server-assigned character identity used for world entry. |
| `name` | `string` | Yes | Server-provided character name. |
| `slot` | `integer` (uint32) | Yes | Stable ordinal in the server-provided character list. |

### ClientCharacterTitle

One earned title with optional localized content; unknown IDs remain selectable.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint32) | Yes | Server-reported title identity. |
| `name` | `string` \| `null` | No | Localized name, absent when content does not resolve this ID. |

### ClientCharacterTitleSelection

Complete title-selection facts, absent until the initial registry is received.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `entries` | [`ClientCharacterTitle`](#clientcharactertitle)[] | Yes | Earned title entries, with presentation ordering left to the frontend. |
| `selectedId` | `integer` (uint32) | Yes | Current server selection or optimistic selection; zero denotes none. |

### ClientCombatControlState

Coarse lifecycle exposed to presentation without leaking reducer bookkeeping.

**Values:** `"idle"`, `"charging"`, `"waiting-for-readiness"`, `"active"`, `"retiring"`

### ClientWorldActivationCause

Replacement activation causes proven by the protocol/retail trace.

**Values:** `"initial-entry"`, `"teleport"`

### CombatFeedbackDetail

Typed combat feedback payload emitted by `ApiEvent::CombatFeedback`.

- `attack-done`
  Fields: `error`: `string`, `ok`: `boolean`
- `attack-commenced`
- `attacker-notification`
  Fields: `criticalHit`: `boolean`, `damage`: `integer` (uint32), `damageType`: `string`, `defenderName`: `string`, `healthPercent`: `number` (double)
- `defender-notification`
  Fields: `attackerName`: `string`, `criticalHit`: `boolean`, `damage`: `integer` (uint32), `damageLocation`: `string`, `damageType`: `string`, `healthPercent`: `number` (double)
- `evasion-attacker`
  Fields: `defenderName`: `string`
- `evasion-defender`
  Fields: `attackerName`: `string`
- `victim-notification`
  Fields: `deathMessage`: `string`
- `killer-notification`
  Fields: `deathMessage`: `string`
- `player-killed`
  Fields: `deathMessage`: `string`, `killerId`: [`Guid`](#guid), `victimId`: [`Guid`](#guid)

### CombatModeOutcome

Settlement outcome of `set-combat-mode`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `matched` | `boolean` | Yes | `true` when the confirmed mode matches the requested mode (`false` if the server fell back to `"peace"`). |
| `mode` | `string` | Yes | Confirmed server combat mode (`"peace"`, `"melee"`, `"missile"`, or `"magic"`). |

### CombatModeSpec

**Values:** `"peace"`, `"melee"`, `"missile"`, `"magic"`

### CombatView

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `combatMode` | `string` | Yes | — |
| `profile` | [`AttackProfileSpec`](#attackprofilespec) \| `null` | No | — |
| `state` | [`ClientCombatControlState`](#clientcombatcontrolstate) | Yes | — |
| `target` | [`Guid`](#guid) \| `null` | No | — |

### CommandOutcome

Discriminated settlement outcome carried by `CommandResponse.outcome` when `wait.until = "settled"`.

- `busy`
- `appraisal`
- `item-use`
- `vendor-trade`
- `auto-merge`
- `navigation`
- `jump`
- `lifecycle`
- `combat-mode`
- `inventory`

### CommandRequest

Request envelope for `POST /v1/command`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `command` | [`ApiCommand`](#commands) | Yes | — |
| `wait` | [`WaitPolicy`](#waitpolicy) | No | Default `{"timeoutMs":10000,"until":"accepted"}` |

### CommandResponse

Response returned by `POST /v1/command` and WS `command` requests.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `accepted` | `boolean` | Yes | — |
| `correlationId` | `integer` (uint64) \| `null` | No | — |
| `latestEventSeq` | `integer` (uint64) | Yes | — |
| `outcome` | [`CommandOutcome`](#commandoutcome) \| `null` | No | — |
| `settled` | `boolean` | Yes | — |
| `timedOut` | `boolean` | Yes | — |

### ComponentShortfall

Components that still need stock after the fill.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `name` | `string` | Yes | Display name, or the item template ID if the definition is unresolved. |
| `quantity` | `integer` (uint32) | Yes | Additional units needed to reach the target. |

### ComponentTargetChanges

Target edits for a character's spell component buyer.

- `edit`: Set the listed (item template, quantity) pairs. A zero removes that target.
  Fields: `quantities`: `any`[][]
- `clear`: Remove the targets currently known to core for this character.

### ComponentTargets

Saved targets for the active character, independent of vendor and catalog availability.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `character` | [`Guid`](#guid) | Yes | — |
| `maxTarget` | `integer` (uint32) | Yes | — |
| `targets` | `any`[][] | Yes | Item template and restock quantity pairs. |

### ConfirmationType

**Values:** `"Undefined"`, `"SwearAllegiance"`, `"AlterSkill"`, `"AlterAttribute"`, `"Fellowship"`, `"CraftInteraction"`, `"Augmentation"`, `"YesNo"`

### ConfirmationView

Active server confirmation dialog requiring explicit acceptance or denial.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `confirmationType` | [`ConfirmationType`](#confirmationtype) | Yes | — |
| `context` | `integer` (uint32) | Yes | — |
| `requestId` | `integer` (uint64) | Yes | — |
| `text` | `string` | Yes | — |

### ContactStateView

Physical surface-contact classification for the local player's runtime body (`GET /v1/self`).

- `"unknown"` — Contact has not been classified yet (for example in reduced `Navigation` mode or before the first physics solve).
- `"airborne"` — Player body is currently airborne (jumping or falling).
- `"sliding"` — Player body is contacting a slope steeper than the walkable threshold and sliding down it.
- `"grounded"` — Player body is supported on a walkable floor or terrain surface.

### ContainerView

Carried container and its direct contents.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `itemCapacity` | `integer` (uint32) \| `null` | No | — |
| `items` | [`InventoryItemView`](#inventoryitemview)[] | Yes | — |
| `name` | `string` \| `null` | No | — |
| `packCapacity` | `integer` (uint32) \| `null` | No | — |

### ContractContact

Selected contact and destination kept together.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `location` | [`ContractLocation`](#contractlocation) | Yes | Selected contact's location. |
| `name` | `string` | Yes | Authored NPC name. |
| `role` | [`ContractContactRole`](#contractcontactrole) | Yes | Starting/ending authored role. |

### ContractContactRole

Authored role of the selected contact, rather than an inferred quest objective.

- `"start"` — Contact from the starting fields.
- `"end"` — Contact from the ending fields.

### ContractDeadline

Deadline semantics independent of completion/status.

- `finished`: The deadline is no longer running; this does not complete the quest.
- `running`: Remaining deadline duration at snapshot production.
  Fields: `remainingSeconds`: `number` (double)

### ContractLocation

Destination classification with retail journal labels and lossless outdoor placement.

- `missing`: No authored cell was supplied.
- `indoor`: The cell does not resolve to an outdoor terrain square.
  Fields: `cellId`: `integer` (uint32)
- `outdoor`: Retail cell-based Journal labels alongside the original authored placement.
  Fields: `latitude`: `number` (double), `longitude`: `number` (double), `position`: [`WorldPosition`](#worldposition)

### ContractRow

Resolved journal facts or an explicit content lookup failure for one identity.

- `resolved`: Static definition and tracker successfully joined.
  Fields: `area`: [`ContractLocation`](#contractlocation), `contact`: [`ContractContact`](#contractcontact) \| `null`, `deadline`: [`ContractDeadline`](#contractdeadline) \| `null`, `description`: `string`, `id`: `integer` (uint32), `name`: `string`, `status`: [`ContractStatus`](#contractstatus)
- `unresolved`: Keep the tracker visible/removable when static content is missing.
  Fields: `id`: `integer` (uint32)

### ContractStatus

Shared quest state, with counter text and repeat semantics already interpreted.

- `available`: The quest is available; this does not imply completion history.
- `inProgress`: Started/counter state; absent authored counter text remains ordinary progress.
  Fields: `progress`: `string` \| `null`
- `completed`: Completed without a repeat flag/duration.
- `waitingToRepeat`: A positive repeat duration expires to Available without another server update.
  Fields: `remainingSeconds`: `number` (double)

### ContractsSnapshot

One coherent shared read model, sampled without periodic core publication.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `rows` | [`ContractRow`](#contractrow)[] | Yes | Every retained identity, including unresolved content. |

### ControlSource

Identifies whether a command originated from direct human interaction or automation.

**Values:** `"user"`, `"automation"`

### CorpseConsentCommandSpec

- `grant`
  Fields: `playerName`: `string`
- `revoke`
  Fields: `playerName`: `string`

### DeathLocationsView

Recorded player death locations (`GET /v1/self/death-locations`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `lastOutdoor` | `any` | No | Most recent outdoor death location, if recorded. |
| `recent` | `any` | No | Recent death locations in reverse chronological order. |

### EnchantmentChannel

Independent server query that contributes beneath an affected-stat heading.
 Attack/defense-wide skill effects are added after the ordinary skill query.

**Values:** `"ordinary"`, `"attackSkills"`, `"defenseSkills"`

### EnchantmentKey

Identity used by update and removal packets; layer is not stacking priority.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `layer` | `integer` (uint16) | Yes | — |
| `spellId` | `integer` (uint16) | Yes | — |

### EnchantmentKind

Classification of an ordinary effect; item group cooldowns have their own contract.

**Values:** `"beneficial"`, `"harmful"`, `"vitae"`

### EnchantmentLayerGroup

One independently effective category in one affected-stat/operation context.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `affectedStat` | [`AffectedStat`](#affectedstat) | Yes | — |
| `channel` | [`EnchantmentChannel`](#enchantmentchannel) | Yes | Distinguishes independent queries beneath the same stat and category. |
| `effective` | [`EnchantmentKey`](#enchantmentkey) | Yes | — |
| `operation` | [`EnchantmentOperation`](#enchantmentoperation) | Yes | — |
| `overridden` | [`EnchantmentKey`](#enchantmentkey)[] | Yes | — |
| `spellCategory` | `integer` (uint16) | Yes | — |
| `statLabel` | `string` | Yes | Authoritative display label formatted by world for all client views. |

### EnchantmentOperation

Server resolves additive and multiplicative modifiers in separate query contexts.

**Values:** `"additive"`, `"multiplicative"`, `"other"`

### EnduranceRating

Qualitative resistance and regeneration tiers derived from current Strength and Endurance.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `regeneration` | [`EnduranceTier`](#endurancetier) | Yes | — |
| `resistance` | [`EnduranceTier`](#endurancetier) | Yes | — |

### EnduranceTier

Qualitative endurance tier shown on the retail character info sheet.

**Values:** `"none"`, `"poor"`, `"mediocre"`, `"hardy"`, `"resilient"`, `"indomitable"`

### EntityDetail

Detailed entity view returned by `GET /v1/entities/{guid}`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `armorProfile` | `any` | No | — |
| `creatureProfile` | `any` | No | — |
| `facts` | [`EntityFactsView`](#entityfactsview) \| `null` | No | — |
| `properties` | [`EntityPropertiesView`](#entitypropertiesview) \| `null` | No | — |
| `spellBook` | `integer` (uint32)[] | Yes | — |
| `summary` | [`EntitySummary`](#entitysummary) | Yes | — |
| `weaponProfile` | [`WeaponProfileView`](#weaponprofileview) \| `null` | No | — |

### EntityDetailQuery

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `properties` | `boolean` | No | When `true`, includes full named `WorldObject` property maps. (default `false`) |

### EntityFactsView

Derived client gameplay facts on an entity (`EntityDetail.facts`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `blocksMovement` | `boolean` | Yes | `true` when the entity is physically solid to dynamic collision; flips to `false` when a door opens or an object becomes ethereal/hidden. |
| `canOfferTrade` | `boolean` | Yes | — |
| `canPickUp` | `boolean` | Yes | — |
| `canReceiveGive` | `boolean` | Yes | — |
| `canTrade` | `boolean` | Yes | — |
| `corpseOpen` | `boolean` | Yes | — |
| `isCorpse` | `boolean` | Yes | — |
| `isHostile` | `boolean` | Yes | — |
| `isLocked` | `boolean` \| `null` | No | — |
| `isOpen` | `boolean` \| `null` | No | Open state on doors and containers. On world-placed doors this is derived from live `!blocksMovement` (since remote lever/timer toggles update `PhysicsState::ETHEREAL` without re-broadcasting appraised `PropertyBool::Open`); on non-door containers it uses `PropertyBool::Open` when present. |
| `itemCapacity` | `integer` (uint32) \| `null` | No | — |
| `lockTool` | [`LockToolView`](#locktoolview) \| `null` | No | — |
| `ownedByPlayer` | `boolean` | Yes | — |
| `packCapacity` | `integer` (uint32) \| `null` | No | — |
| `summonOwner` | [`Guid`](#guid) \| `null` | No | — |
| `useCapability` | [`ItemUseCapabilityView`](#itemusecapabilityview) | Yes | — |
| `worldContainerContent` | `boolean` | Yes | — |

### EntityFilter

Filter parameters for `GET /v1/entities` and `ApiQuery::Entities`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `category` | `string` \| `null` | No | Comma-separated entity categories to include: `player`, `npc`, `vendor`, `monster`, `weapon`, `apparel`, `container`, `item`, `consumable`, `money`, `key`, `writable`, `healing_kit`, `mana_stone`, `door`, `portal`, `life_stone`, `chest`, `wand`, `tool`, `static_object`, `unknown`. Note: puzzle levers, switches, and triggers do not have a dedicated category and often appear under `door`, `item`, `static_object`, or `unknown`. (default `null`) |
| `container` | [`Guid`](#guid) \| `null` | No | Restrict results to entities directly contained inside this container GUID (e.g. a backpack or `InventoryView.openWorldContainer`). (default `null`) |
| `includeFacts` | `boolean` | No | When `true`, attaches derived gameplay `facts` (including `blocksMovement`, `isOpen`, `isLocked`, `useCapability`) to each returned `EntitySummary`, avoiding N+1 `entity-detail` round-trips. (default `false`) |
| `limit` | `integer` (uint) \| `null` | No | Maximum number of nearest entities to return (results are sorted by ascending `distanceToSelf`). (default `null`) |
| `maxDistance` | `number` (float) \| `null` | No | Maximum distance in meters from the local player. (default `null`) |
| `name` | `string` \| `null` | No | Case-insensitive substring match against the entity name. (default `null`) |
| `wcid` | `integer` (uint32) \| `null` | No | Exact Weenie Class ID (WCID) filter. (default `null`) |

### EntityGuidPath

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | `integer` (uint32) | Yes | Decimal entity GUID. |

### EntityPropertiesView

Full raw `WorldObject` property maps keyed by canonical property name.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `bools` | map of `boolean` | Yes | — |
| `dids` | map of [`Guid`](#guid) | Yes | — |
| `floats` | map of `number` (double) | Yes | — |
| `iids` | map of [`Guid`](#guid) | Yes | — |
| `int64s` | map of `integer` (int64) | Yes | — |
| `ints` | map of `integer` (int32) | Yes | — |
| `strings` | map of `string` | Yes | — |

### EntitySummary

Compact summary row returned by `GET /v1/entities`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `bodyPosition` | [`WorldPosition`](#worldposition) \| `null` | No | Simulated/rendered spatial body pose (`SpatialScene`), or `null` when contained, equipped, or without a registered spatial body. |
| `category` | `string` | Yes | — |
| `container` | [`Guid`](#guid) \| `null` | No | — |
| `distanceToSelf` | `number` (float) \| `null` | No | — |
| `facts` | [`EntityFactsView`](#entityfactsview) \| `null` | No | Derived client gameplay facts, populated on `GET /v1/entities` when `includeFacts=true`. |
| `guid` | [`Guid`](#guid) | Yes | — |
| `healthFraction` | `number` (float) \| `null` | No | Target health fraction in `[0.0, 1.0]`; `null` on remote creatures until selected/targeted (retail AC only reports creature health on demand). |
| `isDead` | `boolean` | Yes | — |
| `isHostile` | `boolean` | Yes | — |
| `isVendor` | `boolean` | Yes | — |
| `name` | `string` | Yes | — |
| `position` | [`WorldPosition`](#worldposition) | Yes | Last server-authoritative entity position (`Entity::position`). |
| `scale` | `number` (float) \| `null` | No | Non-default visual scale factor (`DefaultScale`), omitted when equal to `1.0`. |
| `stackCount` | `integer` (uint32) \| `null` | No | — |
| `wcid` | `integer` (uint32) \| `null` | No | — |
| `wielder` | [`Guid`](#guid) \| `null` | No | — |

### EquipmentBindingSpec

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `equipMask` | `integer` (uint32) | Yes | Raw AC `EquipMask` bitflags (copy from `GET /v1/equipment`; for single-item equipping without bitmasks, prefer `inventory` with `target.kind = "equip-preferred"`). |
| `item` | [`Guid`](#guid) \| `null` | No | Item GUID to equip, or `null` to unequip/leave the slot empty. |

### EquipmentView

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `items` | [`EquippedItemView`](#equippeditemview)[] | Yes | — |

### EquippedItemView

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `equipMask` | `integer` (uint32) | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `name` | `string` \| `null` | No | — |
| `slots` | `string`[] | Yes | Decoded kebab-case `EquipMask` slot names (e.g. `["melee-weapon"]`, `["caster"]`, `["chest-armor"]`). |

### EventSpeaker

Speaker identity attached to chat/tell/emote events.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `kind` | [`ChatSpeakerKind`](#chatspeakerkind) | Yes | — |
| `name` | `string` | Yes | — |
| `replyTarget` | [`ChatTellTarget`](#chattelltarget) \| `null` | No | — |

### EventsPage

Cursor-paginated response from `GET /v1/events`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `droppedBefore` | `integer` (uint64) \| `null` | No | Non-null when events older than the requested `since` cursor were evicted from the ring buffer. |
| `events` | [`ApiEventEnvelope`](#apieventenvelope)[] | Yes | — |
| `nextSeq` | `integer` (uint64) | Yes | — |

### EventsQuery

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `limit` | `integer` (uint) | No | Maximum number of events to return in one page (`1..=500`, default `100`). (default `100`) |
| `since` | `integer` (uint64) | No | Return events with `seq > since` (default `0`). (default `0`) |
| `topics` | `string` \| `null` | No | Optional comma-separated topic names (e.g. `chat,combat,selection,hud,entities_lifecycle`). Valid topics match `ApiEventTopic`. (default `null`) |
| `waitMs` | `integer` (uint32) | No | Long-poll duration in milliseconds when no matching events are available yet (max `30000`). (default `0`) |

### FellowshipCommandSpec

- `create`: Creates a new fellowship. Note: fellowship loot sharing is snapshotted by the server from the leader's `ShareFellowshipLoot` character option at creation time, so enable it via `set-character-option` before creating the fellowship.
  Fields: `name`: `string`
- `invite`
  Fields: `target`: [`Guid`](#guid)
- `uninvite`
  Fields: `target`: [`Guid`](#guid)
- `promote-leader`
  Fields: `target`: [`Guid`](#guid)
- `leave`
- `disband`
- `set-open`
  Fields: `open`: `boolean`

### FellowshipMemberView

One active member in the local player's fellowship.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `currentHealth` | `integer` (uint32) | Yes | — |
| `currentMana` | `integer` (uint32) | Yes | — |
| `currentStamina` | `integer` (uint32) | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `level` | `integer` (uint32) | Yes | — |
| `maxHealth` | `integer` (uint32) | Yes | — |
| `maxMana` | `integer` (uint32) | Yes | — |
| `maxStamina` | `integer` (uint32) | Yes | — |
| `name` | `string` | Yes | — |
| `shareLoot` | `boolean` | Yes | — |

### FellowshipView

Active fellowship state (`SocialView.fellowship`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `evenShare` | `boolean` | Yes | — |
| `isLocked` | `boolean` | Yes | — |
| `leaderGuid` | [`Guid`](#guid) \| `null` | No | — |
| `members` | [`FellowshipMemberView`](#fellowshipmemberview)[] | Yes | — |
| `name` | `string` | Yes | — |
| `open` | `boolean` | Yes | — |
| `shareXp` | `boolean` | Yes | — |

### FormulaAttributeInputView

Primary attribute input to a vital or skill formula.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `attribute` | [`AttributeType`](#attributetype) | Yes | — |
| `base` | `integer` (uint32) | Yes | — |
| `effective` | `integer` (uint32) | Yes | — |
| `modifiers` | [`ModifierContributionView`](#modifiercontributionview)[] | Yes | — |

### FriendView

One character entry on the friends list (`SocialView.friends`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `name` | `string` | Yes | — |
| `online` | `boolean` | Yes | — |

### FriendsCommandSpec

- `add`
  Fields: `name`: `string`
- `remove`
  Fields: `guid`: [`Guid`](#guid)

### Gait

**Values:** `"walk"`, `"run"`

### GroupCooldown

One selected server timer per group, sampled at the enclosing snapshot's receipt clock.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `groupId` | `integer` (uint32) | Yes | ACE encodes the shared group in the low fifteen bits of the cooldown spell ID. |
| `remainingSeconds` | `number` (double) | Yes | Seconds left at snapshot time; zero remains harmless until server removal arrives. |

### Guid

**Type:** `integer` (uint32)

### HudAudioCue

Semantic non-diegetic UI attention chime identifier for `hud-play-cue`.

**Values:** `"info"`, `"success"`, `"warn"`, `"error"`, `"alert"`

### HudMarkerGeometry

World-space 3D overlay primitive rendered via existing h3d WebGL2 overlay passes.

- `object`
- `object`
- `object`

### HudMarkerSpec

One keyed 3D HUD marker with an automatic expiration TTL.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `color` | `number` (float)[] | No | Linear RGBA color components in `[0.0, 1.0]`. (default `[0.20000000298023224,0.8500000238418579,1,0.8999999761581421]`) |
| `geometry` | [`HudMarkerGeometry`](#hudmarkergeometry) | Yes | — |
| `id` | `string` | Yes | Stable identifier within `namespace`; upserting the same ID replaces the marker in place. |
| `namespace` | `string` \| `null` | No | Optional logical group (e.g. `"nav"`, `"combat"`) used for targeted clearing. (default `null`) |
| `ttlMs` | `integer` (uint32) | No | Auto-expiration duration in milliseconds (clamped to `[1_000, 300_000]`). (default `60000`) |

### HudStatusPanel

Persistent text-only status panel displayed in h3d's HUD (`hud-set-status`, `GET /v1/hud/status`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `content` | `string` | Yes | Basic markdown body supporting bold (`**text**`), italic (`*text*`), underline (`__text__`), strikethrough (`~~text~~`), bullet lists (`- ` / `* `), task checkboxes (`- [ ] ` / `- [x] `), and numbered lists (`1. `). |
| `title` | `string` \| `null` | No | Optional single-line heading shown in the status panel header. |

### HudStatusView

Active persistent API status HUD panel (`GET /v1/hud/status`, h3d only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `status` | [`HudStatusPanel`](#hudstatuspanel) \| `null` | No | Active status panel payload, or `null` when cleared/inactive. |

### HudToastLevel

Toast severity level for 3D HUD notifications.

**Values:** `"info"`, `"success"`, `"warn"`, `"error"`

### HudWaypointInput

Outdoor waypoint destination input for `hud-set-waypoint`.
 Provide exactly one of printed `coords` (e.g. `"42.3N, 15.8E"`) or outdoor `position`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `coords` | `string` \| `null` | No | Printed AC outdoor map coordinates (e.g. `"42.3N, 15.8E"` or `"12.5S 8.2W"`). (default `null`) |
| `label` | `string` \| `null` | No | Optional short display label (max 64 chars, single line); defaults to formatted AC coords. (default `null`) |
| `position` | [`WorldPosition`](#worldposition) \| `null` | No | Outdoor `WorldPosition` to target. (default `null`) |

### HudWaypointView

Active outdoor navigation waypoint mirrored from h3d's navigation waypoint owner.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `coords` | `string` | Yes | Standard AC map notation (e.g. `"42.3N, 15.8E"`). |
| `label` | `string` | Yes | Display label shown in HUD and tooltips (custom label when set, otherwise `coords`). |
| `lat` | `number` (float) | Yes | Signed unbiased AC latitude in degrees (matches `OutdoorCoordsView.lat`). |
| `lon` | `number` (float) | Yes | Signed unbiased AC longitude in degrees (matches `OutdoorCoordsView.lon`). |
| `position` | [`WorldPosition`](#worldposition) | Yes | Normalized outdoor `WorldPosition` (`coords.z` is `0.0` when created from map coordinates). |

### InspectionSubjectKind

Subject classification of a flattened `ObjectInspectionView`.

**Values:** `"item"`, `"creature"`

### InventoryItemDeltaView

Carried item whose stack count, name, or container changed during a `use-item` command.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `container` | [`Guid`](#guid) | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `name` | `string` | Yes | — |
| `previousStackCount` | `integer` (uint32) \| `null` | No | — |
| `stackCount` | `integer` (uint32) \| `null` | No | — |
| `wcid` | `integer` (uint32) \| `null` | No | — |

### InventoryItemView

Agent-friendly summary of one carried item inside a container (`ContainerView.items`),
 spawned by crafting (`ItemUseOutcome.spawnedItems`), or created by splitting (`InventoryOutcome.createdItem`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `category` | `string` | Yes | — |
| `container` | [`Guid`](#guid) | Yes | Direct containing inventory/pack GUID. |
| `guid` | [`Guid`](#guid) | Yes | — |
| `maxStackSize` | `integer` (uint32) \| `null` | No | — |
| `name` | `string` | Yes | — |
| `stackCount` | `integer` (uint32) \| `null` | No | — |
| `useCapability` | [`ItemUseCapabilityView`](#itemusecapabilityview) | Yes | — |
| `wcid` | `integer` (uint32) \| `null` | No | — |

### InventoryOutcome

Settlement outcome of `inventory` moves/equips/drops/pickups/splits.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `createdItem` | [`InventoryItemView`](#inventoryitemview) \| `null` | No | Newly created stack summary (including container GUID and stack count) when `inventory` performed a `split`. |
| `error` | `string` \| `null` | No | — |
| `item` | [`Guid`](#guid) | Yes | — |
| `settledBy` | `string` | Yes | `"updated"`, `"despawned"`, `"already-in-target"`, or `"rejected"`. |
| `sourceStackCount` | `integer` (uint32) \| `null` | No | Remaining stack count on `item` after a `split`. |

### InventoryTarget

Identity-based destination; no frontend array positions cross this boundary.

- `unequip`: Remove equipped gear into automatically allocated carried storage.
- `pickup`: Acquire a loose world item or accessible external contents into carried storage.
  Fields: `container`: [`Guid`](#guid) \| `null`
- `ground`: Drop an owned carried or equipped object near the character.
- `give`: Give the whole source stack to a plausible world recipient.
  Fields: `guid`: [`Guid`](#guid)
- `split`: Split this positive quantity into newly allocated carried storage.
  Fields: `amount`: `integer` (uint32), `container`: [`Guid`](#guid) \| `null`
- `item`: Merge when compatible with remaining capacity, otherwise insert before this item.
  Fields: `guid`: [`Guid`](#guid)
- `stack`: Merge only; a changed stack must never turn this intent into a positional move.
  Fields: `amount`: `integer` (uint32) \| `null`, `guid`: [`Guid`](#guid)
- `container`: Insert into this container using the frontend's automatic placement preference.
  Fields: `guid`: [`Guid`](#guid)
- `equipment`: Resolve a visible equipment slot to its actual wield location.
  Fields: `mask`: `integer` (uint32)
- `equip-preferred`: Equip an owned item using shared side preference (and ammo top-up when not alternate).
  Fields: `alternate`: `boolean`
- `pack`: Exchange the source and target pack's native positions.
  Fields: `guid`: [`Guid`](#guid)

### InventoryView

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `burden` | `number` (float) \| `null` | No | — |
| `containers` | [`ContainerView`](#containerview)[] | Yes | Carried containers plus the currently open world container (`openWorldContainer`), if any. |
| `openWorldContainer` | [`Guid`](#guid) \| `null` | No | — |
| `projectileSupply` | [`ProjectileSupplyView`](#projectilesupplyview) | Yes | — |
| `pyreals` | `integer` (uint32) \| `null` | No | — |

### ItemUseCapabilityView

Public interaction capability derived from an entity's `ItemUseable` flags.

- `"unavailable"` — Required public description facts have not arrived.
- `"unsupported"` — Public useability explicitly disallows direct use (e.g. a lever-controlled door).
- `"direct"` — Client permits sending direct `use-item` without a target (includes items with `Usable::UNDEF`, such as passive crafting ingredients whose server `OnActivate` may be a no-op).
- `"salvage-tool"` — Authored Ust salvage tool.
- `"targeted"` — Requires a second compatible target object (`use-item` with `source` and `target`).

### ItemUseCompletionView

Terminal `UseDone` status for a guarded `use-item` command.

 Note: in Asheron's Call, crafting recipe mismatches and failed skill rolls complete with
 `weenieError: null` and communicate their result via crafting chat messages and item spawns.

- `completed`: Server returned `UseDone`.
  Fields: `errorMessage`: `string` \| `null`, `weenieError`: `string` \| `null`
- `timed-out`: Timed out waiting for `UseDone`; server outcome remains unknown.
- `aborted`: Local operation ownership was retired without a completion.

### ItemUseOutcome

Settlement outcome of `use-item` when `wait.until = "settled"`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `completion` | [`ItemUseCompletionView`](#itemusecompletionview) | Yes | — |
| `messages` | `string`[] | No | Crafting, salvaging, and system messages observed while this `use-item` was in flight. (default `[]`) |
| `removedItems` | [`RemovedInventoryItemView`](#removedinventoryitemview)[] | No | Carried items consumed or removed from inventory during this `use-item`. (default `[]`) |
| `sequence` | `integer` (uint32) | Yes | — |
| `spawnedItems` | [`InventoryItemView`](#inventoryitemview)[] | No | Carried items newly added to inventory during this `use-item` (after draining any `CreateObject` packets trailing `UseDone` on `SmartboxQueue`). (default `[]`) |
| `updatedItems` | [`InventoryItemDeltaView`](#inventoryitemdeltaview)[] | No | Carried items whose stack count, name, or container actually changed during this `use-item` (excluding untouched siblings whose container slot index merely shifted). (default `[]`) |

### ItemUseTargetPreview

Result of `ApiPreviewRequest::ItemUseTarget`.

 Reflects client-side targeting bitmask, ownership, and location checks (plus lockpick chance).
 Because Asheron's Call crafting recipes are server-authoritative, `eligible: true` means the
 client permits sending `use-item` — not that a crafting recipe exists for the pair.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `eligible` | `boolean` | Yes | — |
| `lockpickSuccessPercent` | `number` (double) \| `null` | No | — |
| `reason` | `string` \| `null` | No | Client-side reason why targeting is rejected when `eligible == false`; omitted when eligible. |

### JumpToPreview

Result of `ApiPreviewRequest::JumpTo`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `apexZ` | `number` (float) \| `null` | No | Maximum body Z altitude reached along the predicted trajectory (useful under low ceilings). |
| `attempts` | `integer` (uint8) | Yes | Number of collision rollouts performed (`0` on pre-flight rejection, `1` for explicit power, `1..=10` for auto-solve). |
| `flightDurationMs` | `integer` (uint32) \| `null` | No | Predicted flight duration in milliseconds for the selected or best attempt. |
| `landedPosition` | [`WorldPosition`](#worldposition) \| `null` | No | Predicted first-impact touchdown surface position (not the final post-slide resting position; the character may coast slightly forward on touchdown under ground friction), or the closest diagnostic landing when `reachable == false`. |
| `power` | `number` (float) \| `null` | No | Selected or auto-solved jump power (`null` if pre-flight validation failed). |
| `reachable` | `boolean` | Yes | `true` iff a collision-verified arc lands on the requested target surface. |
| `reason` | [`TargetedJumpUnreachableReason`](#targetedjumpunreachablereason) \| `null` | No | Structured reason when `reachable == false`. |
| `trajectory` | [`WorldPosition`](#worldposition)[] \| `null` | No | Sampled `WorldPosition` points along the collision-simulated physics trajectory, present when `includeTrajectory: true` was requested. |

### LateralMotion

Signed character motion perpendicular to the facing axis.

**Values:** `"left"`, `"right"`

### LifecycleOutcome

Settlement outcome of `select-character` or `logout`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `lifecycle` | [`LifecyclePhase`](#lifecyclephase) | Yes | — |
| `rejection` | `string` \| `null` | No | — |

### LifecyclePhase

Coarse client lifecycle phase identifier shared identically across discovery records,
 `GET /v1/info`, and settlement outcomes (`"in-world"`, `"portal-space"`, etc.).

**Values:** `"connecting"`, `"authenticating"`, `"character-selection"`, `"entering-world"`, `"portal-space"`, `"in-world"`, `"logging-out"`, `"exiting"`

### LifecyclePhaseView

Detailed client lifecycle state advertised in `ApiInfo.lifecycleDetail` and `lifecycle` events.

- `connecting`
- `authenticating`
- `character-selection`
  Fields: `characters`: [`ClientCharacterSummary`](#clientcharactersummary)[], `maxSlots`: `integer` (uint32), `rejection`: `string` \| `null`
- `entering-world`
  Fields: `characterGuid`: [`Guid`](#guid)
- `portal-space`
  Fields: `cause`: [`ClientWorldActivationCause`](#clientworldactivationcause), `worldGeneration`: `integer` (uint64)
- `in-world`
- `logging-out`
- `exiting`
  Fields: `reason`: `string`

### LocalNavigationFinished

Event payload published when local steering concludes.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `correlationId` | `integer` (uint64) | Yes | — |
| `outcome` | [`LocalNavigationOutcome`](#localnavigationoutcome) | Yes | — |

### LocalNavigationOutcome

Terminal outcome emitted once when a local steering operation ends.

**Values:** `"arrived"`, `"stuck"`, `"target-lost"`, `"timed-out"`, `"cancelled"`, `"superseded"`, `"interrupted-by-user"`, `"interrupted-by-server"`, `"teleported"`

### LocalSteeringGoal

High-level local steering goal executed through `MovementSystem`.

- `move-to`: Steer toward a fixed world position and stop within `arrival_distance`.
  Fields: `arrivalDistance`: `number` (float), `destination`: [`WorldPosition`](#worldposition), `finalHeading`: `number` (float) \| `null`, `gait`: [`Gait`](#gait)
- `approach`: Steer toward a live entity and stop within `arrival_distance` (defaults to entity use radius or 1m).
  Fields: `arrivalDistance`: `number` (float) \| `null`, `gait`: [`Gait`](#gait), `target`: [`Guid`](#guid)
- `follow`: Continuously follow a live entity within `follow_distance` until cancelled or lost.
  Fields: `followDistance`: `number` (float), `gait`: [`Gait`](#gait), `target`: [`Guid`](#guid)
- `face-heading`: Turn in place to face an absolute AC heading (radians).
  Fields: `heading`: `number` (float)
- `face-entity`: Turn in place to face a live entity.
  Fields: `target`: [`Guid`](#guid)

### LocalSteeringStatus

Read-only snapshot of the currently active local steering operation.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `correlationId` | `integer` (uint64) | Yes | — |
| `goal` | [`LocalSteeringGoal`](#localsteeringgoal) | Yes | — |
| `origin` | [`ControlSource`](#controlsource) | Yes | — |
| `remainingDistance` | `number` (float) \| `null` | No | Current distance to the goal when measurable. |
| `settled` | `boolean` | Yes | True when `Follow` is currently settled within range and awaiting target movement. |

### LockToolView

Lock-tool classification on keys and lockpicks.

- `key`
- `lockpick`
  Fields: `bonus`: `integer` (int32) \| `null`

### LongitudinalMotion

Signed character motion along the facing axis.

**Values:** `"forward"`, `"backward"`

### LuminanceAugmentationEntry

One active luminance augmentation track and its rank count.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `count` | `integer` (uint32) | Yes | — |
| `kind` | [`LuminanceAugmentationKind`](#luminanceaugmentationkind) | Yes | — |

### LuminanceAugmentationKind

Luminance augmentation tracks surfaced on the retail character info sheet.

**Values:** `"baseDamage"`, `"specDamage"`, `"baseDamageReduction"`, `"specDamageReduction"`, `"baseCritDamage"`, `"specCritDamage"`, `"baseCritReduction"`, `"specCritReduction"`, `"surgeChance"`, `"itemManaUsage"`, `"itemManaGain"`, `"healing"`, `"skilledCraft"`, `"skilledSpec"`, `"allSkills"`

### MeleeMastery

Melee weapon mastery reported via `PropertyInt::MeleeMastery`.

- `unarmedWeapons`
- `swords`
- `axes`
- `maces`
- `spears`
- `daggers`
- `staves`
- `twoHandedWeapons`
- `unknown`
  Fields: `id`: `integer` (int32)

### ModifierBreakdownView

Aggregate enchantment multipliers and additive modifiers applied to a stat.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `additive` | `number` (float) | Yes | — |
| `contributions` | [`ModifierContributionView`](#modifiercontributionview)[] | Yes | — |
| `multiplier` | `number` (float) | Yes | — |

### ModifierContributionView

One spell category's winning enchantment contribution on a stat.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `channel` | [`EnchantmentChannel`](#enchantmentchannel) | Yes | — |
| `effective` | [`EnchantmentKey`](#enchantmentkey) | Yes | — |
| `operation` | [`EnchantmentOperation`](#enchantmentoperation) | Yes | — |
| `overridden` | [`EnchantmentKey`](#enchantmentkey)[] | Yes | — |
| `value` | `number` (float) | Yes | — |

### MotionEventFrame

Opt-in live-only motion sample pushed over WebSocket when `includeMotionHz` is enabled.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `position` | [`WorldPosition`](#worldposition) | Yes | — |
| `timestampMs` | `integer` (uint64) | Yes | — |

### ObjectInspectionView

Flattened object appraisal payload returned on `request-appraisal` / `AppraisalCompleted`.

 Unlike internal `ObjectInspection` (which double-nests `details.details`), this surface places
 `kind` alongside a single `details` object and enriches `weapon.damageTypes` and
 `artwork.itemTypes` with decoded kebab-case flag names.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `description` | `string` \| `null` | No | — |
| `details` | `any` | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `kind` | [`InspectionSubjectKind`](#inspectionsubjectkind) | Yes | — |
| `level` | `integer` (uint32) \| `null` | No | — |
| `name` | `string` | Yes | — |

### OutdoorCoordsPreview

Result of `ApiPreviewRequest::OutdoorCoords`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outdoorCoords` | [`OutdoorCoordsView`](#outdoorcoordsview) | Yes | Equivalent AC outdoor map coordinates (`lat`, `lon`, `alt`, and printed `label`). |
| `position` | [`WorldPosition`](#worldposition) | Yes | Canonical outdoor `WorldPosition` (on `coords -> position` conversion, `coords.z` is sampled from resident terrain when `terrainResident` is `true`, otherwise `0.0`; on `position -> coords`, preserves the caller's `coords.z`). |
| `terrainResident` | `boolean` | Yes | `true` when `coords` was resolved against resident terrain and `position.coords.z` was sampled. |

### OutdoorCoordsView

Outdoor AC map coordinates corresponding to an outdoor `WorldPosition`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `alt` | `number` (float) | Yes | Elevation in world meters (`coords.z`). |
| `label` | `string` | Yes | Standard AC map notation (e.g. `"42.3N, 15.8E"`). |
| `lat` | `number` (float) | Yes | Signed unbiased latitude in degrees (North positive, South negative). |
| `lon` | `number` (float) | Yes | Signed unbiased longitude in degrees (East positive, West negative). |

### PortalTraversalKind

How a grounded actor can traverse an indoor cell portal.

- `"walk"` — Continuous floor within step-up/step-down tolerance; `steer (move-to)` can walk across.
- `"drop"` — Open aperture with a vertical drop deeper than step-down height; retail edge protection blocks walking off it, so callers must use `jump-to` or choose an alternate `walk` route.
- `"none"` — Non-traversable opening (window, narrow transom sliver, ceiling shaft, or high ledge).

### ProjectileSupplyView

Equipped projectile/ammunition supply state (`InventoryView.projectileSupply`).

- `pending`: Equipment or consumption facts are incomplete; never interpret as zero.
  Fields: `appraisal`: [`Guid`](#guid) \| `null`
- `not-applicable`: No missile weapon is equipped.
- `finite`: Server-confirmed remaining equipped ammunition count.
  Fields: `count`: `integer` (uint32)
- `unlimited`: Equipped projectile source is confirmed unlimited.

### Quaternion

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `w` | `number` (float) | Yes | — |
| `x` | `number` (float) | Yes | — |
| `y` | `number` (float) | Yes | — |
| `z` | `number` (float) | Yes | — |

### RangedMastery

Ranged/magic mastery reported via `PropertyInt::RangedMastery`.

- `bows`
- `crossbows`
- `thrownWeapons`
- `magicalSpells`
- `unknown`
  Fields: `id`: `integer` (int32)

### RaycastHitView

One ray result within `RaycastPreview`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `anchor` | [`Guid`](#guid) | Yes | — |
| `cellId` | [`Guid`](#guid) \| `null` | No | — |
| `distance` | `number` (float) \| `null` | No | — |
| `entityGuid` | [`Guid`](#guid) \| `null` | No | Populated with the occluding door's GUID when `includeDynamicDoors: true` hit a closed door. |
| `hit` | `boolean` | Yes | — |
| `normal` | [`Vector3`](#vector3) \| `null` | No | — |
| `point` | [`Vector3`](#vector3) \| `null` | No | — |
| `uncovered` | `boolean` | Yes | — |

### RaycastPreview

Result of `ApiPreviewRequest::Raycast`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `results` | [`RaycastHitView`](#raycasthitview)[] | Yes | — |

### RaycastSpec

One ray segment for batch static collision raycasting (`POST /v1/preview` `raycast`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `from` | [`WorldPosition`](#worldposition) \| `null` | No | Start position; defaults to the local player's position + 1.5m eye height when omitted. (default `null`) |
| `to` | [`WorldPosition`](#worldposition) | Yes | End target position in world coordinates. |

### RecallDestination

Built-in travel actions; spell casting and privileged map teleport are separate behaviors.

- `"lifestone"` — Normal lifestone binding, stored by ACE as Sanctuary.
- `"marketplace"` — Marketplace destination configured by the server.
- `"house"` — Effective character or account house.
- `"allegiance-housing"` — Monarch's mansion or villa, subject to server-owned guest access.
- `"allegiance-hometown"` — Allegiance bindstone destination.
- `"pk-arena"` — Server-selected arrival point in the PK arena.
- `"pk-lite-arena"` — Server-selected arrival point in the PK Lite arena.

### RemovedInventoryItemView

Carried item consumed or removed from inventory during a `use-item` command.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `container` | [`Guid`](#guid) | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `name` | `string` | Yes | — |
| `previousStackCount` | `integer` (uint32) \| `null` | No | — |
| `wcid` | `integer` (uint32) \| `null` | No | — |

### ResistanceStat

Elemental or physical damage resistance stat affected by enchantments.

**Values:** `"slash"`, `"pierce"`, `"bludgeon"`, `"fire"`, `"cold"`, `"acid"`, `"electric"`, `"nether"`

### Resistances

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `acid` | `number` (float) | Yes | — |
| `bludgeon` | `number` (float) | Yes | — |
| `cold` | `number` (float) | Yes | — |
| `electric` | `number` (float) | Yes | — |
| `fire` | `number` (float) | Yes | — |
| `nether` | `number` (float) | Yes | — |
| `pierce` | `number` (float) | Yes | — |
| `slash` | `number` (float) | Yes | — |

### ResolvedEnchantment

One record retained exactly once even if several affected-stat groups refer to it.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `key` | [`EnchantmentKey`](#enchantmentkey) | Yes | — |
| `kind` | [`EnchantmentKind`](#enchantmentkind) | Yes | — |
| `powerLevel` | `integer` (uint32) | Yes | — |
| `remainingSeconds` | `number` (double) \| `null` | No | — |
| `spellCategory` | `integer` (uint16) | Yes | — |
| `statModKey` | `integer` (uint32) | Yes | — |
| `statModType` | `integer` (uint32) | Yes | — |
| `statModValue` | `number` (float) | Yes | — |

### ResolvedEnchantments

Reusable semantic snapshot; frontends choose filters and display order.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `cooldowns` | [`GroupCooldown`](#groupcooldown)[] | Yes | Unique item reuse groups, separate from ordinary spell presentation and stacking. |
| `groups` | [`EnchantmentLayerGroup`](#enchantmentlayergroup)[] | Yes | — |
| `instances` | [`ResolvedEnchantment`](#resolvedenchantment)[] | Yes | — |

### RestPostureSpec

**Values:** `"standing"`, `"crouching"`, `"sitting"`, `"lying"`

### SalvagePreview

Result of `ApiPreviewRequest::Salvage`.

- `ready`
  Fields: `bags`: [`SalvagePreviewBagView`](#salvagepreviewbagview)[], `tool`: [`Guid`](#guid)
- `pending-details`
  Fields: `items`: [`Guid`](#guid)[], `tool`: [`Guid`](#guid)
- `rejected`
  Fields: `reason`: `string`

### SalvagePreviewBagView

One estimated salvage bag produced by `ApiPreviewRequest::Salvage`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `materialType` | `string` | Yes | — |
| `units` | `integer` (uint32) | Yes | — |
| `workmanship` | `number` (double) | Yes | — |

### SalvageSubmitOutcomeView

Typed dispatch outcome emitted by `ApiEvent::SalvageSubmitted`.

- `rejected`
  Fields: `reason`: `string`
- `changed`
  Fields: `evaluation`: [`SalvagePreview`](#salvagepreview)
- `dispatched`

### SchemaNamePath

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `name` | `string` | Yes | OpenAPI component schema name (e.g. `ApiCommand`, `EntitySummary`, `CharacterSheetView`). |

### ScreenshotQuery

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `maxWidth` | `integer` (uint32) | No | Maximum image width in pixels (`64..=2560`, default `960`; aspect ratio preserved). (default `960`) |
| `quality` | `number` (float) | No | JPEG quality in `[0.1, 1.0]` (default `0.8`). (default `0.800000011920929`) |

### SelectionView

Currently selected entity in the frontend UI (`GET /v1/selection`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) \| `null` | No | Selected entity GUID in decimal, or `null` when nothing is selected. |

### SelfView

Current local-player vitals, pose, combat stance, busy state, and economy summary.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `airborne` | `boolean` | Yes | Whether the local player's physical body is currently airborne. |
| `authoritativePosition` | [`WorldPosition`](#worldposition) \| `null` | No | Last server-authoritative player position (`Entity::position`). |
| `burden` | `number` (float) \| `null` | No | — |
| `busy` | [`BusyOperationKind`](#busyoperationkind) \| `null` | No | — |
| `combatMode` | `string` | Yes | — |
| `confirmation` | [`ConfirmationView`](#confirmationview) \| `null` | No | — |
| `contact` | [`ContactStateView`](#contactstateview) | Yes | Current surface-contact state (`"grounded"`, `"sliding"`, `"airborne"`, or `"unknown"`). Useful for distinguishing steep-slope sliding from flat-ground obstacles after `steer` stalls. |
| `guid` | [`Guid`](#guid) | Yes | — |
| `heading` | `number` (float) \| `null` | No | Current facing heading in AC radians (`0 = West`, `PI/2 = North`, `PI = East`, `3*PI/2 = South`, increasing clockwise). |
| `health` | `integer` (uint32) | Yes | — |
| `healthMax` | `integer` (uint32) | Yes | — |
| `jump` | [`TargetedJumpStatus`](#targetedjumpstatus) \| `null` | No | Active queued or in-flight targeted jump, if any. |
| `mana` | `integer` (uint32) | Yes | — |
| `manaMax` | `integer` (uint32) | Yes | — |
| `name` | `string` \| `null` | No | — |
| `navigation` | [`LocalSteeringStatus`](#localsteeringstatus) \| `null` | No | — |
| `outdoorCoords` | [`OutdoorCoordsView`](#outdoorcoordsview) \| `null` | No | Outdoor AC map coordinates when outdoors; `null` indoors or when position is unavailable. |
| `position` | [`WorldPosition`](#worldposition) \| `null` | No | Local simulated runtime pose (falls back to server-authoritative pose when absent). |
| `pyreals` | `integer` (uint32) \| `null` | No | — |
| `serverTime` | `number` (double) \| `null` | No | — |
| `spellCastTarget` | [`Guid`](#guid) \| `null` | No | — |
| `stamina` | `integer` (uint32) | Yes | — |
| `staminaMax` | `integer` (uint32) | Yes | — |

### SkillBonusContributionView

Nonzero augmentation or enlightenment bonus applied to a skill.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `source` | [`SkillBonusSourceView`](#skillbonussourceview) | Yes | — |
| `value` | `integer` (uint32) | Yes | — |

### SkillBonusSourceView

Source of a server-owned flat bonus on a skill.

**Values:** `"allSkills"`, `"skilledMelee"`, `"skilledMissile"`, `"skilledMagic"`, `"enlightenment"`, `"jackOfAllTrades"`, `"specializedLuminance"`

### SkillBreakdownView

Detailed formula, augmentation, vitae, and modifier breakdown for a skill.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `baseBonuses` | [`SkillBonusContributionView`](#skillbonuscontributionview)[] | Yes | — |
| `currentBonuses` | [`SkillBonusContributionView`](#skillbonuscontributionview)[] | Yes | — |
| `finalization` | [`StatFinalizationView`](#statfinalizationview) | Yes | — |
| `formula` | [`SkillFormulaBreakdownView`](#skillformulabreakdownview) | Yes | — |
| `modifiers` | [`ModifierBreakdownView`](#modifierbreakdownview) | Yes | — |
| `vitae` | `number` (float) | Yes | — |
| `wideAdditiveRounded` | `number` (float) | Yes | — |
| `wideModifiers` | [`ModifierContributionView`](#modifiercontributionview)[] | Yes | — |

### SkillDefinitionView

Static skill metadata from `SkillTable`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `description` | `string` | Yes | — |
| `id` | `integer` (uint32) | Yes | — |
| `name` | `string` | Yes | — |
| `specializedCost` | `integer` (int32) | Yes | — |
| `trainedCost` | `integer` (int32) | Yes | — |

### SkillFormulaBreakdownView

Outcome of an authored skill formula evaluation.

- `applied`
  Fields: `formula`: [`AttributeFormulaBreakdownView`](#attributeformulabreakdownview)
- `no-formula`
- `unusable`

### SkillStatView

Numeric skill stat record (`CharacterSkillView.stat`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `base` | `integer` (uint32) | Yes | — |
| `breakdown` | [`SkillBreakdownView`](#skillbreakdownview) | Yes | — |
| `current` | `integer` (uint32) | Yes | — |
| `init` | `integer` (uint32) | Yes | — |
| `nextRankXp` | `integer` (uint32) \| `null` | No | — |
| `ranks` | `integer` (uint32) | Yes | — |
| `skillType` | [`SkillType`](#skilltype) | Yes | — |
| `specializedCost` | `integer` (uint32) | Yes | — |
| `spentXp` | `integer` (uint32) | Yes | — |
| `trainedCost` | `integer` (uint32) | Yes | — |
| `training` | [`TrainingLevel`](#traininglevel) | Yes | — |

### SkillType

**Values:** `"Axe"`, `"Bow"`, `"Crossbow"`, `"Dagger"`, `"Mace"`, `"MeleeDefense"`, `"MissileDefense"`, `"Sling"`, `"Spear"`, `"Staff"`, `"Sword"`, `"ThrownWeapon"`, `"UnarmedCombat"`, `"ArcaneLore"`, `"MagicDefense"`, `"ManaConversion"`, `"Spellcraft"`, `"ItemTinkering"`, `"AssessPerson"`, `"Deception"`, `"Healing"`, `"Jump"`, `"Lockpick"`, `"Run"`, `"Awareness"`, `"ArmsAndArmorRepair"`, `"AssessCreature"`, `"WeaponTinkering"`, `"ArmorTinkering"`, `"MagicItemTinkering"`, `"CreatureEnchantment"`, `"ItemEnchantment"`, `"LifeMagic"`, `"WarMagic"`, `"Leadership"`, `"Loyalty"`, `"Fletching"`, `"Alchemy"`, `"Cooking"`, `"Salvaging"`, `"TwoHandedCombat"`, `"Gearcraft"`, `"VoidMagic"`, `"HeavyWeapons"`, `"LightWeapons"`, `"FinesseWeapons"`, `"MissileWeapons"`, `"Shield"`, `"DualWield"`, `"Recklessness"`, `"SneakAttack"`, `"DirtyFighting"`, `"Challenge"`, `"Summoning"`

### SocialView

Combined social state (`GET /v1/social`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `allegiance` | [`AllegianceView`](#allegianceview) | Yes | — |
| `contracts` | [`ContractsSnapshot`](#contractssnapshot) \| `null` | No | — |
| `fellowship` | [`FellowshipView`](#fellowshipview) \| `null` | No | — |
| `friends` | [`FriendView`](#friendview)[] \| `null` | No | — |
| `squelch` | [`SquelchView`](#squelchview) \| `null` | No | — |

### SpellCastAim

Caller intent for a spellbook cast; normal casting resolves spell semantics.

- `normal`: Selection captured at submission; self and naturally untargeted spells ignore it.
  Fields: `selection`: [`Guid`](#guid) \| `null`
- `untargeted`: Deliberately cast without a recipient, even for normally targeted spells.

### SpellCastReadinessView

Live character prerequisites for casting an inspected spell right now.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `hasCasterEquipped` | `boolean` | Yes | Whether a casting implement (`EquipMask::CASTER`) is currently equipped. |
| `inMagicMode` | `boolean` | Yes | Whether the character is currently in `"magic"` combat mode. |
| `known` | `boolean` \| `null` | No | Whether the character knows this spell (`null` before spellbook login state arrives). |
| `sufficientMana` | `boolean` \| `null` | No | Whether current mana is at least the spell's `baseMana` (`null` if spell metadata is absent). |

### SpellCastingRouteView

Ordinary-cast targeting route for a spellbook spell.

- `"self-target"` — Targets the caster directly regardless of selection.
- `"untargeted"` — Requires no target object.
- `"selected-target"` — Requires an explicit target selection (`aim.selection`).

### SpellComponentCategory

Retail spell component categories used for the component buyer's category filter.

**Values:** `"scarab"`, `"herb"`, `"powder"`, `"potion"`, `"talisman"`, `"taper"`, `"pea"`

### SpellComponentView

Static mapping from a formula component ID to the item template used for restocking.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `category` | [`SpellComponentCategory`](#spellcomponentcategory) \| `null` | No | Restocking category when the component has one. |
| `componentId` | `integer` (uint32) | Yes | ID found in spell formula slots. |
| `name` | `string` | Yes | Name from the component table. |
| `wcid` | `integer` (uint32) \| `null` | No | Absent for formula elements without an item template. |

### SpellComponentsQuery

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `search` | `string` \| `null` | No | Case-insensitive substring match on component name. |

### SpellDefinitionView

Static spell metadata from `SpellCatalog`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `baseMana` | `integer` (uint32) | Yes | — |
| `baseRangeConstant` | `number` (float) | Yes | — |
| `baseRangeMod` | `number` (float) | Yes | — |
| `bitfield` | `integer` (uint32) | Yes | — |
| `castingRoute` | [`SpellCastingRouteView`](#spellcastingrouteview) | Yes | Decoded targeting route (`self-target`, `untargeted`, or `selected-target`). |
| `category` | `integer` (uint32) | Yes | — |
| `components` | `integer` (uint32)[] | Yes | Authored formula component IDs, independent of the current character. |
| `description` | `string` | Yes | — |
| `duration` | `number` (double) \| `null` | No | — |
| `effectiveComponents` | [`CharacterSpellFormulaView`](#characterspellformulaview) \| `null` | No | Character-specific formula, present when requested. |
| `iconId` | `integer` (uint32) | Yes | — |
| `id` | `integer` (uint32) | Yes | — |
| `isBeneficial` | `boolean` | Yes | True when the spell is beneficial (buff/heal/etc.) rather than harmful. |
| `name` | `string` | Yes | — |
| `power` | `integer` (uint32) | Yes | — |
| `school` | `string` | Yes | — |

### SpellFormulaPreview

Formula availability inside `SpellInspectionPreview::Ready`.

- `pending`
- `ready`
  Fields: `components`: `integer` (uint32)[], `ingredients`: [`SpellIngredientView`](#spellingredientview)[] \| `null`
- `failed`
  Fields: `detail`: `string`

### SpellIdPath

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint32) | Yes | Decimal spell ID. |

### SpellInclude

Optional character-dependent projection of a catalog spell.

**Values:** `"effectiveComponents"`

### SpellIngredientView

One effective formula ingredient, grouped by formula component ID.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `componentId` | `integer` (uint32) | Yes | ID shared with the raw slots and component catalog. |
| `name` | `string` \| `null` | No | Absent when the component definition is unavailable. |
| `unitsPerCast` | `integer` (uint8) | Yes | Number of occurrences in one cast of the spell. |
| `wcid` | `integer` (uint32) \| `null` | No | Item template ID for `set-component-targets`, when the catalog maps one. |

### SpellInspectionPreview

Result of `ApiPreviewRequest::SpellInspection`.

- `pending`
- `missing`
- `ready`
  Fields: `formula`: [`SpellFormulaPreview`](#spellformulapreview), `rangeMetres`: `number` (float), `readiness`: [`SpellCastReadinessView`](#spellcastreadinessview)

### SpellQuery

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `include` | [`SpellInclude`](#spellinclude) \| `null` | No | Include the active character's effective ingredients. |

### SpellbookView

Known spells and active cast target (`GET /v1/self/spells`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `castTarget` | [`Guid`](#guid) \| `null` | No | Current target GUID of an in-progress spell cast, if any. |
| `knownSpells` | `integer` (uint32)[] \| `null` | No | Spell IDs known by the local character, or `null` before character login completes. |

### SpellsQuery

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `ids` | `string` \| `null` | No | Comma-separated decimal spell IDs. |
| `include` | [`SpellInclude`](#spellinclude) \| `null` | No | Include the active character's effective ingredients. |
| `known` | `boolean` | No | When `true`, returns only spells known by the local character. (default `false`) |
| `school` | `string` \| `null` | No | Case-insensitive substring match on magic school name. (default `null`) |
| `search` | `string` \| `null` | No | Case-insensitive substring match on spell name. (default `null`) |

### SphereSweepPreview

Result of `ApiPreviewRequest::SphereSweep`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `anchor` | [`Guid`](#guid) | Yes | — |
| `blocked` | `boolean` | Yes | — |
| `fraction` | `number` (float) | Yes | — |
| `normal` | [`Vector3`](#vector3) \| `null` | No | — |
| `point` | [`Vector3`](#vector3) | Yes | — |
| `uncovered` | `boolean` | Yes | — |

### SquelchCharacterView

One squelched character or account record (`SquelchView.characters`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `account` | `boolean` | Yes | — |
| `coverage` | `string` | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `name` | `string` | Yes | — |
| `removalScope` | `string` \| `null` | No | — |

### SquelchCommandSpec

- `add`
  Fields: `name`: `string`
- `remove`
  Fields: `guid`: [`Guid`](#guid)

### SquelchGlobalView

Global squelch filter summary (`SquelchView.globals`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `coverage` | `string` | Yes | — |
| `name` | `string` | Yes | — |

### SquelchView

Squelch/ignore database summary (`SocialView.squelch`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `accounts` | map of [`Guid`](#guid) | Yes | — |
| `characters` | [`SquelchCharacterView`](#squelchcharacterview)[] | Yes | — |
| `globals` | [`SquelchGlobalView`](#squelchglobalview) | Yes | — |

### StandardAugmentationEntry

One active standard augmentation track and its rank count.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `count` | `integer` (uint32) | Yes | — |
| `kind` | [`StandardAugmentationKind`](#standardaugmentationkind) | Yes | — |

### StandardAugmentationKind

Standard augmentation tracks surfaced on the retail character info sheet.

**Values:** `"innateStrength"`, `"innateEndurance"`, `"innateCoordination"`, `"innateQuickness"`, `"innateFocus"`, `"innateSelf"`, `"resistanceSlash"`, `"resistancePierce"`, `"resistanceBlunt"`, `"resistanceAcid"`, `"resistanceNether"`, `"resistanceFire"`, `"resistanceFrost"`, `"resistanceLightning"`, `"specializeSalvaging"`, `"specializeItemTinkering"`, `"specializeArmorTinkering"`, `"specializeMagicItemTinkering"`, `"specializeWeaponTinkering"`, `"specializeGearcraft"`, `"extraPackSlot"`, `"increasedCarryingCapacity"`, `"lessDeathItemLoss"`, `"spellsRemainPastDeath"`, `"criticalDefense"`, `"bonusXp"`, `"bonusSalvage"`, `"bonusImbueChance"`, `"fasterRegen"`, `"increasedSpellDuration"`, `"infusedCreatureMagic"`, `"infusedItemMagic"`, `"infusedLifeMagic"`, `"infusedWarMagic"`, `"infusedVoidMagic"`, `"skilledMelee"`, `"skilledMissile"`, `"skilledMagic"`, `"damageBonus"`, `"damageReduction"`, `"criticalExpertise"`, `"criticalPower"`, `"jackOfAllTrades"`

### StatFinalizationView

Rounding and floor step applied when computing an effective stat value.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `beforeRounding` | `number` (float) | Yes | — |
| `minimum` | `number` (float) | Yes | — |
| `result` | `integer` (uint32) | Yes | — |
| `rounded` | `number` (float) | Yes | — |

### StatTargetView

Stat target currently awaiting an authoritative progression change (`CharacterSheetView.guardedTargets`).

- `attribute`
  Fields: `attribute`: [`AttributeType`](#attributetype)
- `vital`
  Fields: `vital`: [`VitalType`](#vitaltype)
- `skill`
  Fields: `skill`: [`SkillType`](#skilltype)

### SummoningMastery

Summoning specialty reported via `PropertyInt::SummoningMastery`.

- `primalist`
- `necromancer`
- `naturalist`
- `unknown`
  Fields: `id`: `integer` (int32)

### TargetedJumpFinished

Terminal outcome emitted on `jump-finished` (for admitted jumps) or returned inline on
 pre-flight rejections (`correlation_id: None`, no event emitted).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `correlationId` | `integer` (uint64) \| `null` | No | Core-minted correlation ID for admitted jumps (`None` for pre-flight rejections). |
| `matchedTarget` | `boolean` | Yes | Whether touchdown was within support-sphere tolerance of the requested target. |
| `origin` | [`ControlSource`](#controlsource) | Yes | — |
| `outcome` | [`TargetedJumpOutcome`](#targetedjumpoutcome) | Yes | — |
| `position` | [`WorldPosition`](#worldposition) \| `null` | No | Actual player position when the jump settled or was rejected. |
| `power` | `number` (float) \| `null` | No | Power actually committed (`None` if rejected before takeoff). |
| `predictedLanding` | [`WorldPosition`](#worldposition) \| `null` | No | Diagnostic predicted first-impact landing point when `outcome == RejectedUnreachable`. |
| `unreachableReason` | [`TargetedJumpUnreachableReason`](#targetedjumpunreachablereason) \| `null` | No | Structured reachability reason when `outcome == RejectedUnreachable`. |

### TargetedJumpOutcome

Terminal outcome of an admitted or pre-flight-rejected targeted jump command.

**Values:** `"landed"`, `"rejected-unreachable"`, `"rejected-airborne"`, `"rejected-unsupported"`, `"rejected-overburdened"`, `"rejected-launch"`, `"interrupted-by-user"`, `"cancelled"`, `"superseded"`, `"teleported"`, `"timed-out"`

### TargetedJumpStatus

Active targeted jump snapshot exposed on `SelfView` while a jump is queued or in-flight.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `correlationId` | `integer` (uint64) | Yes | — |
| `power` | `number` (float) | Yes | — |
| `target` | [`WorldPosition`](#worldposition) | Yes | — |

### TargetedJumpUnreachableReason

Structured reason why a targeted jump preview or auto-solve could not reach its target.

**Values:** `"airborne"`, `"out-of-range"`, `"insufficient-power"`, `"blocked"`, `"non-walkable-target"`, `"collision-unavailable"`, `"flight-horizon-exhausted"`, `"body-unavailable"`, `"invalid-target"`

### TradeRequest

A negotiation command captures its partner; additions and acceptance also capture the displayed offer.

- `open`: Initiate negotiations; server registration establishes the session.
  Fields: `partner`: [`Guid`](#guid)
- `add`: Offer whole sources admitted against one displayed revision; acknowledgments remain per item.
  Fields: `items`: [`Guid`](#guid)[], `partner`: [`Guid`](#guid), `revision`: `integer` (uint32)
- `accept`: Accept only the exact published offer revision.
  Fields: `partner`: [`Guid`](#guid), `revision`: `integer` (uint32)
- `withdraw`: Withdraw this player's acceptance without changing either offer.
  Fields: `partner`: [`Guid`](#guid)
- `reset`: Clear both players' offers while retaining negotiations.
  Fields: `partner`: [`Guid`](#guid)
- `close`: End negotiations for both players.
  Fields: `partner`: [`Guid`](#guid)

### TradeSessionView

Active player-to-player trade negotiation state.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `initiatorGuid` | [`Guid`](#guid) | Yes | — |
| `partnerGuid` | [`Guid`](#guid) | Yes | — |
| `partnerSide` | [`TradeSideView`](#tradesideview) | Yes | — |
| `revision` | `integer` (uint32) | Yes | Monotonic client revision required by `trade` `add` and `accept` actions. |
| `selfSide` | [`TradeSideView`](#tradesideview) | Yes | — |

### TradeSideView

One participant's side of an active player-to-player trade window.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `accepted` | `boolean` | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `items` | [`Guid`](#guid)[] | Yes | — |

### TradeView

Player-to-player trade snapshot (`GET /v1/trade` and `TradeUpdated` events).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `pendingItems` | [`Guid`](#guid)[] | Yes | Offered item GUIDs still awaiting server acknowledgment. |
| `trade` | [`TradeSessionView`](#tradesessionview) \| `null` | No | Active trade session, or `null` when no trade window is open. |

### TrainingLevel

**Values:** `"Unusable"`, `"Untrained"`, `"Trained"`, `"Specialized"`

### Turn

**Values:** `"left"`, `"right"`

### UiPrintStyle

Local UI chat/log print styling (never transmitted to the game server).

**Values:** `"info"`, `"warn"`, `"error"`, `"system"`, `"combat"`, `"magic"`, `"trade"`

### Vector3

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `x` | `number` (float) | Yes | — |
| `y` | `number` (float) | Yes | — |
| `z` | `number` (float) | Yes | — |

### VendorCurrencyQuoteView

Projected balance of one currency affected by a vendor trade draft.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `current` | `integer` (uint32) | Yes | — |
| `name` | `string` | Yes | — |
| `projected` | `integer` (int64) | Yes | — |
| `wcid` | `integer` (uint32) | Yes | — |

### VendorDraftQuoteView

Complete price and affordability breakdown for a valid vendor trade draft.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `affordable` | `boolean` | Yes | — |
| `buys` | [`VendorLineQuoteView`](#vendorlinequoteview)[] | Yes | — |
| `currencies` | [`VendorCurrencyQuoteView`](#vendorcurrencyquoteview)[] | Yes | — |
| `sells` | [`VendorLineQuoteView`](#vendorlinequoteview)[] | Yes | — |

### VendorFillOptions

User-selected restrictions for a component fill.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `budget` | `integer` (uint32) \| `null` | No | Ceiling on the additional cost of this fill, in pyreals. |
| `category` | [`SpellComponentCategory`](#spellcomponentcategory) \| `null` | No | If set, fill only this retail category. |

### VendorFillView

Proposed additions and any remaining limits on the fill.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `budgetReached` | `boolean` | Yes | The next component's purchase would have exceeded the additional budget. |
| `draft` | [`VendorTradeSpec`](#vendortradespec) | Yes | Exact vendor-trade payload after adding available components. |
| `shortfalls` | [`ComponentShortfall`](#componentshortfall)[] | Yes | Unavailable quantities for evaluated targets. |

### VendorItemView

Agent-friendly summary of one item stocked by an open vendor.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `category` | `string` | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `maxStackSize` | `integer` (uint32) \| `null` | No | — |
| `name` | `string` | Yes | — |
| `stackCount` | `integer` (uint32) | Yes | — |
| `unitBuyPrice` | `integer` (uint32) \| `null` | No | Quoted purchase price for 1 unit under the vendor's buy multiplier, when calculable. |
| `value` | `integer` (uint32) | Yes | Intrinsic per-unit value (pyreals or alternate currency base). |
| `vendorSupply` | `integer` (uint32) \| `null` | No | Remaining vendor supply (`None` means unlimited stock). |
| `wcid` | `integer` (uint32) | Yes | — |

### VendorLineQuoteView

Quoted single buy or sell line inside `VendorDraftQuoteView`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `amount` | `integer` (uint32) | Yes | — |
| `item` | [`Guid`](#guid) | Yes | — |
| `mergeKey` | `integer` (uint32) \| `null` | No | — |
| `total` | `integer` (uint32) | Yes | — |

### VendorLineSpec

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `amount` | `integer` (uint32) | Yes | — |
| `item` | [`Guid`](#guid) | Yes | — |

### VendorPreviewOutcomeView

Evaluation verdict for `VendorPreviewView`.

- `ready`
  Fields: `fill`: [`VendorFillView`](#vendorfillview) \| `null`, `quote`: [`VendorDraftQuoteView`](#vendordraftquoteview)
- `rejected`
  Fields: `reason`: `string`

### VendorPreviewView

Result of `ApiPreviewRequest::Vendor`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outcome` | [`VendorPreviewOutcomeView`](#vendorpreviewoutcomeview) | Yes | — |
| `sequence` | `integer` (uint32) | Yes | — |
| `vendor` | [`Guid`](#guid) | Yes | — |

### VendorTradeOutcomeView

Terminal phase verdict on `VendorTradeResultView`.

- `completed`
- `failed`
  Fields: `message`: `string`, `phase`: [`VendorTradePhaseView`](#vendortradephaseview)

### VendorTradePhaseView

Phase at which a vendor trade failed.

**Values:** `"selling"`, `"buying"`

### VendorTradeResultView

Typed settlement result of `vendor-trade` / `ApiEvent::VendorTradeFinished`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outcome` | [`VendorTradeOutcomeView`](#vendortradeoutcomeview) | Yes | — |
| `saleIssue` | `string` \| `null` | No | — |
| `sequence` | `integer` (uint32) | Yes | — |
| `sold` | [`Guid`](#guid)[] | Yes | — |
| `vendor` | [`Guid`](#guid) | Yes | — |

### VendorTradeSpec

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `buys` | [`VendorLineSpec`](#vendorlinespec)[] | No | Default `[]` |
| `sells` | [`Guid`](#guid)[] | No | Owned item GUIDs to sell (whole stacks). (default `[]`) |
| `vendor` | [`Guid`](#guid) | Yes | — |

### VendorValueLimitsView

Inclusive per-unit value bounds accepted by a vendor when buying from the player.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `maximum` | `integer` (uint32) \| `null` | No | — |
| `minimum` | `integer` (uint32) \| `null` | No | — |

### VendorView

Open vendor inventory and pricing parameters (`GET /v1/vendor` and `VendorUpdated` events).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `alternateCurrencyAmount` | `integer` (uint32) | Yes | — |
| `alternateCurrencyName` | `string` | Yes | — |
| `alternateCurrencyWcid` | `integer` (uint32) | Yes | — |
| `buyMultiplier` | `number` (float) | Yes | — |
| `items` | [`VendorItemView`](#vendoritemview)[] | Yes | — |
| `merchandiseItemTypes` | `integer` (uint32) | Yes | — |
| `sellMultiplier` | `number` (float) | Yes | — |
| `valueLimits` | [`VendorValueLimitsView`](#vendorvaluelimitsview) | Yes | — |
| `vendorGuid` | [`Guid`](#guid) | Yes | — |

### VitalBreakdownView

Detailed formula and modifier breakdown for a vital.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `finalization` | [`StatFinalizationView`](#statfinalizationview) | Yes | — |
| `formula` | [`AttributeFormulaBreakdownView`](#attributeformulabreakdownview) \| `null` | No | — |
| `modifiers` | [`ModifierBreakdownView`](#modifierbreakdownview) | Yes | — |

### VitalType

**Values:** `"Health"`, `"Stamina"`, `"Mana"`

### WaitPolicy

Optional waiting behavior for `POST /v1/command` and WS `command` frames.

 Commands with async runtime/server settlement under `until = "settled"` are `select-character`,
 `logout`, `set-combat-mode`, `inventory`, `auto-merge-container`, `use-entity`, `use-item`,
 `request-appraisal`, `steer` (`move-to`/`approach`/`face-heading`/`face-entity`), `jump-to`,
 `cast-spell`, and `vendor-trade`; other commands return `settled: false` immediately upon
 admission (`outcome: null`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `timeoutMs` | `integer` (uint32) | No | Timeout in milliseconds when `until = "settled"` (default `10_000`, capped at `30_000`). (default `10000`) |
| `until` | [`WaitUntil`](#waituntil) | No | Default `"accepted"` |

### WaitUntil

**Values:** `"accepted"`, `"settled"`

### WaypointView

Active outdoor navigation waypoint in the frontend HUD (`GET /v1/hud/waypoint`, h3d only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `waypoint` | [`HudWaypointView`](#hudwaypointview) \| `null` | No | Active outdoor waypoint, or `null` when no waypoint is set. |

### WeaponProfileView

Decoded weapon combat stats (`EntityDetail.weaponProfile`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `damage` | `integer` (uint32) | Yes | — |
| `damageMod` | `number` (double) | Yes | — |
| `damageType` | `integer` (uint32) | Yes | Raw `DamageType` bitmask from the server weapon profile. |
| `damageTypes` | `string`[] | Yes | Decoded kebab-case `DamageType` flag names (e.g. `["fire"]`, `["slash", "pierce"]`, `["base"]`). |
| `damageVariance` | `number` (double) | Yes | — |
| `maxVelocity` | `number` (double) | Yes | — |
| `maxVelocityEstimated` | `integer` (uint32) | Yes | — |
| `weaponLength` | `number` (double) | Yes | — |
| `weaponOffense` | `number` (double) | Yes | — |
| `weaponSkill` | `integer` (uint32) | Yes | Numeric `SkillType` ID from the server weapon profile. |
| `weaponSkillName` | `string` \| `null` | No | Decoded `SkillType` variant name matching `/v1/self/sheet` and appraisal (e.g. `"LightWeapons"`, `"MissileWeapons"`). |
| `weaponTime` | `integer` (uint32) | Yes | — |

### WorldCellsQuery

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `landblock` | `integer` (uint32) \| `null` | No | Optional decimal landblock or EnvCell GUID; defaults to the player's current landblock. (default `null`) |

### WorldCellsView

Resident indoor cell-portal graph for a landblock (`GET /v1/world/cells`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `cells` | [`CellTopologyView`](#celltopologyview)[] | Yes | All resident indoor cells in `landblockId` with their doorway portal connections. |
| `currentCellId` | [`Guid`](#guid) \| `null` | No | Local player's current indoor EnvCell GUID, or `null` when outdoors or in another landblock. |
| `isOutdoor` | `boolean` | Yes | True when the local player is currently outdoors. |
| `landblockId` | [`Guid`](#guid) | Yes | Normalized landblock owner GUID (`(id & 0xFFFF_0000) \| 0xFFFF`). |

### WorldPosition

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `coords` | [`Vector3`](#vector3) | Yes | — |
| `landblockId` | [`Guid`](#guid) | Yes | — |
| `rotation` | [`Quaternion`](#quaternion) | No | Default `{"w":1,"x":0,"y":0,"z":0}` |
