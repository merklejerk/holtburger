<!-- Generated from crates/holtburger-live-api/openapi.json and src/server/agent_guide.md. Do not edit by hand; run `npm run generate:live-api-docs`. -->

# Holtburger Live API Reference

Generated from the authoritative OpenAPI 3.1 contract (**API v3.2.0**). For setup, `/api` chat controls, and AI agent onboarding, see the [crate architecture](./ARCHITECTURE.md). Machine-readable schema: [`openapi.json`](./openapi.json) · [`live-api.d.ts`](./live-api.d.ts).

## Mental model and interaction rhythm

### Discovering the Exact Schema (Save Tokens)

`GET /v1/openapi.json` is the authoritative OpenAPI 3.1 contract. Inspect individual schemas instead of loading the full document:

- List schema names: `GET /v1/schemas` (offline: `api schema`).
- Fetch one schema: `GET /v1/schema/{name}` (case-insensitive, offline: `api schema <Name>`) — e.g. `ApiCommand`, `ApiPreviewRequest`, `ApiPreviewResponse`, `ApiQuery`, `ApiEvent`, `EntitySummary`, `CharacterSheetView`, `HousingView`, `WsClientFrame`, `WsServerFrame`.
- List routes: inspect top-level `paths` keys in `GET /v1/openapi.json`.
- **Version & cache hygiene**: Always compare `apiVersion`, `schemaHash` (a deterministic fingerprint of the canonicalized OpenAPI 3.1 contract), and `capabilities` from `GET /v1/info` (or the `GET /` header) before reusing persisted notes, client wrappers, or cached schemas across sessions. Send `If-None-Match: "<schemaHash>"` to `GET /v1/openapi.json` for `304 Not Modified` validation, and re-fetch affected `GET /v1/schema/{name}` entries whenever `schemaHash` changes.

### Interaction Rhythm

- **Lifecycle & discovery**: `DiscoveryRecord.lifecycle` (`api instances --json`) and `GET /v1/info` `lifecycle` share kebab-case `LifecyclePhase` strings (`"in-world"`, `"portal-space"`, `"character-selection"`, etc.).
- **Reads (`GET /v1/...`)** and **Previews (`POST /v1/preview`)** are pure read-only snapshots/checks; every preview response is tagged by `"kind"`.
- **Commands (`POST /v1/command`)** take `wait`: `until: "accepted"` returns on admission; `until: "settled"` waits for async completion (`timeoutMs` capped at `30000`). For &gt;30s walks, use `"accepted"` and watch `navigation-finished`. For `recall` (~16–19s retail channel), omit `timeoutMs` (defaults to `25000` ms; never pass `15000` ms).
- **Events**: long-poll `GET /v1/events?since=<seq>&waitMs=<ms>` (optional `topics`) or connect to `WS /v1/ws` for live subscriptions, multiplexed requests, and opt-in throttled motion frames.
- **Co-op control**: Human input always interrupts automation steering. When paused, automation commands return `automation_paused` (local `h3d.hud` and `/api say` remain active).

### Asheron's Call Mental Model & Gotchas

- **Coordinates & unsigned IDs**: Outdoors use N/S/E/W coords (`outdoorCoords` on `/v1/self`; convert via `preview` `outdoor-coords`, which samples resident terrain or the static terrain catalog even when `terrainResident: false`). Indoors use cell-local `(x, y, z)` (`landblockId` = room `cellId`). Because `landblockId` is unsigned `u32` (high IDs set bit 31), coerce bitwise masks with `>>> 0` in JS/TS. `guid` fields are decimal `u32`.
- **Indoor topology (`GET /v1/world/cells`)**: Filter `portal.walkable === true` for walking and steer to `portal.floorCenter` (never mid-doorway `portal.center`). `traversal === "ledge"` (`walkable: false`) marks jumpable indoor chasms (verify with `preview` `jump-to`); `"none"` marks windows/transoms. Outdoor exits have `isOutdoor === true`, `otherCellId: null`, and horizontal unit `inwardNormal` pointing *into* the EnvCell (step inside via `floorCenter + inwardNormal * 2.0`).
- **Entities vs. inventory**:
  - Pass `worldOnly=true` on `GET /v1/entities` (or WS `filter.worldOnly: true`) to drop carried/wielded gear, monster-held attachments, and projectiles *before* `limit` truncation. Pass `includeFacts=true` to avoid N+1 `entity-detail` calls.
  - `position` is server-authoritative; `bodyPosition` is client-simulated (contained/equipped items have `distanceToSelf: null` and `bodyPosition: null`).
  - `GET /v1/inventory` returns all carried containers/items plus any currently open chest/corpse — skip `container.guid === openWorldContainer` when checking owned items. `ContainerView.usedItemSlots` / `usedPackSlots` and `InventoryItemView.slotKind` (`"item"`, `"container"`, `"foci"`, `"pending"`) expose `itemCapacity` vs. `packCapacity` occupancy directly.
  - Rare drops have `isRare: true` on `EntitySummary` and `InventoryItemView` pre-appraisal and emit a `system` chat line `"<Killer> has discovered the <Item>!"`.
  - Appraisal-backed fields on `GET /v1/entities/{guid}` are point-in-time snapshots: `ItemCurMana` / `inspection.details.mana` are only sent by the server on appraisal (not after Mana Stone recharges or periodic mana burn, so re-`examine` to refresh), and `EnchantedValue.unbuffed` is populated only where the wire protocol provides a separate base value (weapon damage/speed/attack and armor protections — never item `armor` AL, defense modifiers, or mana conversion).
- **Crafting, item use & pickup busy window**: `preview` `item-use-target` checks client bitmasks/ownership/lockpick chance only — recipes are server-authoritative, so `eligible: true` does not prove a recipe exists. Settled `use-item`, `inventory` `split`, and `auto-merge-container` return carried-item diffs (`spawnedItems`/`updatedItems`/`removedItems`/`createdItem`). Server pickup animations can keep the character briefly busy after `pickup` settles; if the next `give`/`inventory` returns `settledBy: "rejected"` with a busy error (`"You're too busy!"`), wait ~400 ms and retry.
- **Spell components & vendor restocking**:
  - Query `GET /v1/content/spells?known=true&include=effectiveComponents` (add `hasComponents=true` to filter to castable stock; requery `pending` formulas after inventory arrives). `POST /v1/preview` `spell-inspection` reports `readiness.hasComponents` and `missingComponents`.
  - Saved targets live at `GET /v1/self/component-targets` and update via `set-component-targets` (target `0` removes an entry).
  - Open a vendor with `use-entity` / `use-item` (`until: "settled"` drains `VendorUpdated` so `GET /v1/vendor` is ready), preview restock with `preview` `vendor` + `fill: {}`, inspect `shortfalls`/`budgetReached`, and submit `outcome.fill.draft` via `vendor-trade`.
- **Doors, levers, chests, corpses & portals**:
  - Doors with `facts.useCapability == "unsupported"` require a lever/switch/key (levers may classify as `door`, `item`, `static_object`, or `unknown`; lockpicks are `key`).
  - On doors, `facts.blocksMovement` and `facts.isOpen` (`!blocksMovement`) are authoritative pre-appraisal; `facts.isLocked` stays `null` until appraised or a failed open is observed (`facts.lockDifficulty` exposes `ResistLockpick`). Switches toggle open doors shut — verify live state right before pulling.
  - Settled `use-entity` on a locked door or chest sets `outcome.locked: true` (`succeeded: false`) directly from the lock refusal, without needing a separate appraisal round-trip; on a closed chest/corpse it also reports `outcome.openedContainer` (`false` + refusal in `outcome.error` if denied) and drains announced item spawns so `GET /v1/inventory` is populated immediately (`ContainerView.pendingItemCount` tracks any remaining in-flight items).
  - Out-of-range `use-entity` runs server approach without obstacle avoidance — `steer` close first around obstacles/cliffs. Portal summoning right after teleporting may hit `"You have been teleported too recently."` (~4–5 s backoff).
- **Progression, books & housing**:
  - Quote character builds in one call with `preview` `progression` (`intents` batch up to 64: `raise`, `raise-max`, `train` reusing `StatTargetView` from `GET /v1/self/sheet`), then spend XP or skill credits with settled `command` `progression`. `CharacterSheetView` exposes `maxRanks` (`190` attributes, `196` vitals, `208` trained skills, `226` specialized skills); `nextRankXp` is the **cumulative** total XP threshold for `ranks + 1` (subtract `spentXp` for remaining XP, `null` at cap or on untrained/unusable skills).
  - Opening a book, note, or scroll (`use-entity` or `use-item`) populates `EntityDetail.book` (`GET /v1/entities/{guid}`) and emits `book-opened` on `books`. Fetch unfetched pages (`text: null`) with settled `read-book-page` (`outcome.kind == "book-page"` returns the page text directly).
  - Read effective home, open crystal profile, guest access, and search results via `GET /v1/housing`; auto-fill pyreals/trade notes with `preview` `housing-payment` (`operation: { kind: "fill", wcid }`) before submitting `housing` `pay`, and administer permissions/abandonment via `housing` `manage`.
- **Chat, emotes, fellowship & `h3d.hud`**:
  - `ui-print` is client-local; `chat` transmits to the server (Unicode punctuation is normalized to ASCII; use `server-command` for `/` or `@` server commands, since `say` is literal local speech). `soul-emote` requires `peace` mode and fails during sheathing — wait ~1–1.5 s after `set-combat-mode: "peace"` settles. Set `ShareFellowshipLoot` via `set-character-option` on the leader *before* `fellowship create`. Live fellowship member vitals are subscribed automatically whenever the Live API is active.
  - Users can message bots locally via `/api say` or `/bot` (`user-message` on `automation`, works while paused). In `h3d` chat, `42.3N, 15.8E` renders as a waypoint link and `[Label](0xHEX)` renders as an entity link.
  - When `h3d.hud` is advertised, `hud-toast` (with optional `cue`), 3D `hud-upsert-markers` (rotation-free `WorldPoint`, optional `lineWidth`/`depthTest`, and `ttlMs: null` for persistent markers) / `GET /v1/hud/markers`, `hud-set-waypoint` / `GET /v1/hud/waypoint`, markdown `hud-set-status` / `GET /v1/hud/status`, read-only `GET /v1/hud/bars` (loadout `bindings` pass straight into `apply-equipment-set`), declarative `hud-upsert-chat-rules` / `hud-clear-chat-rules` / `GET /v1/hud/chat-rules` (presentation-only `eat` or `style` `prefix` rules), `hud-play-cue`, and `GET /v1/screenshot` (returns JSON `{ contentType, dataBase64, camera }` with frame-atomic AC-space pinhole `camera` projection — unproject pixel `(u, v)` via `dir = normalize(forward + right * (ndcX * tan(fovYDeg/2) * aspect) + up * (ndcY * tan(fovYDeg/2)))` and pass `camera.position` directly as `from` in `preview` `raycast`) are available even while paused.
  - Custom servers & extended telemetry: `EntityPropertiesView.unknown` retains non-retail numeric property IDs losslessly; `ApiEvent::Chat` carries raw `chatTypeId`; `ApiEvent::CombatFeedback` emits parsed `spell-damage` / `spell-resisted` events; and `send-custom-opcode` / `custom_opcodes` topic bridge non-retail opcodes outside `holtburger-protocol`'s known tables.

### Navigation, Jumps & Combat

- **Movement policies (`movementPolicy` / `movement.physical` vs. `movement.noclip`)**: Check `GET /v1/info` `movementPolicy` (`"physical"` vs. `"navigation"`) and capabilities (`"movement.physical"` vs. `"movement.noclip"`). Physical clients (`h3d`) run 3D swept collision, closed-door blocking, edge protection, and `jump-to`. Navigation clients (TUI) use point-containment linear 3D interpolation that passes straight through walls, closed/locked doors, entities, slopes, and ledges without gravity, committing poses to the server only when inside a valid EnvCell or outdoor landblock (extended 15s void stuck window; stalls populate `navigationDetail` with `inVoid`, `unavailableOwner`, and `candidatePosition` on `LocalNavigationFinished`). Target valid floor/entity points directly with `steer` `move-to` (sampling outdoor terrain Z via `preview` `outdoor-coords` on &gt;300 m legs and sidestepping stray portals), while remembering ACE still enforces locked chests, entity interaction range/valid-cell placement, and combat LoS through walls and closed doors (`raycast` with `includeDynamicDoors: true`).
- **Targeted jumps & walkable ledges**: Preview with `preview` `jump-to` (accepts optional `from` for hypothetical multi-hop chain verification before leaping; `landedPosition` is first impact — character may coast slightly further) and execute with `command` `jump-to` (`until: "settled"` settles on `jump-finished`). Omitting `power` auto-solves the lowest ceiling-safe arc (including safe `>= 1.2 m` downward drops) and returns `accepted: false` (`rejected-unreachable` or `rejected-airborne`) without interrupting an in-flight jump. Check `airborne` / `jump` on `GET /v1/self`. For vertical jumping puzzles or elevated wall tops, call `preview` `walkable-surfaces` (scoped by `cellIds` or `center` + `radius`/`minZOffset`/`maxZOffset`, with optional `checkJumpReachable: true` + `from`) to extract exact clearance-verified landing pads (`position`, `normal`, `area`, `boundsMin`, `boundsMax`) straight from the 3D collision mesh without blind raycast grids.
- **Unified pathing (`path`)**: Call `preview` `path` for indoor, outdoor, cross-domain (`outdoor <-> indoor`), and cross-landblock routing (up to 8.2 km outdoors via `content.macro-terrain`), and pass `waypoints` to `steer` `follow-path`. Prefer `CellTopologyView.floorPoint` over `origin` when targeting indoor cells from `GET /v1/world/cells`, and pass `arrivalRadius` (e.g. `2.0–3.0`) for solid chests, pedestals, or behind-counter vendors/NPCs (plus `allowWindowReach: true` when an outdoor caller can interact with an indoor vendor/NPC through an exterior service window). Automatically routes around static geometry, PVS-visible solid props, stationary NPCs/vendors, and non-target outdoor portals (`avoidPortals: true` default, exempting `to`); with `includeDynamicDoors: true` (default), it routes around solid closed doors or returns `reachable: false`, `blockedByDoor`, and smoothed approach `waypoints` leading up to the blocking door. When `reachedGoal: false` with `reachable: true`, follow the resident frontier carrot and re-query with the same `to` as landblocks stream in. When `maxDropHeight > 0.0` (defaults to `0.0`, walkable-only) uses a drop, `dropWaypointIndices` marks pre-drop lips (`follow-path` to lip, then `jump-to` next waypoint). Physical (`h3d`) clients enforce edge protection on drops `>= 1.2 m` (require `jump-to`); `holtburger-cli` steps straight down. When `reachable: false`, branch on `failureReason` (`start-off-mesh`, `goal-off-mesh`, `blocked-by-door`, `node-budget-exceeded`, `goal-unreachable`). Pass `avoidPositions` / `avoidCellIds` / `corridorCellIds` to constrain routes, and `minSlopeNormalZ: 0.72` for extra cliff margin (physical edge protection triggers at `normal.z < 0.664`). Because `coords.z` is feet elevation, pass `heightOffset` (e.g. `0.9`) on `sphere-sweep`. Outdoor `move-to` checks range/progress/arrival in XY. On `outcome: "stuck"`, branch on `stuckDetail.reason` (`steep-slope`, `closed-door`, `entity`, `water`, `static-obstacle`, `edge-drop`). Subscribe to `audio` on `/v1/events` for server `sound-cue` events (e.g. pressure-plate `TriggerActivated` triggers when doors are out of PVS).
- **Combat & LoS**: Use `GET /v1/combat` `recentAttackers` and `EntitySummary.isTargetingSelf` for defensive combat without pulling idle adjacent rooms. Targeted `cast-spell` takes `aim: { kind: "normal", selection: <guid> }` (omitting `selection` falls back to active `set-selection`). `self.navigation.settled` briefly flips `true` between waypoints — don't trigger stationary combat during inter-hop gaps while racing timed doors. Batch chest-height `raycast` (`includeDynamicDoors: true`) for spell/missile LoS (rays cross indoor cell portals and building doorways automatically when `from.coords` starts inside `from.landblockId`, hits return normalized `position`, `from: null` clamps below low ceilings/walls, and `resolvedOrigin` is populated whenever the ray's start was clamped or fell out of `from.landblockId`); restrict mobile casts while running to forward targets so casting does not turn the runner around. Verify required corpse loot (excluding `openWorldContainer`) before taking one-way portals.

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
| `GET` | `/v1/housing` | Get player housing state, crystal profile, guest access, and search results |
| `GET` | `/v1/hud/bars` | Get configured action bars and spell bar (h3d only) |
| `GET` | `/v1/hud/chat-rules` | Get active declarative chat-filter rules (h3d only) |
| `GET` | `/v1/hud/markers` | Get active 3D HUD markers (h3d only) |
| `GET` | `/v1/hud/status` | Get active persistent API status HUD panel (h3d only) |
| `GET` | `/v1/hud/waypoint` | Get active outdoor navigation waypoint (h3d only) |
| `GET` | `/v1/info` | Get client capabilities and session metadata |
| `GET` | `/v1/inventory` | Get inventory containers and currency |
| `POST` | `/v1/preview` | Evaluate a read-only world preview |
| `GET` | `/v1/schema/{name}` | Get one OpenAPI component schema by name |
| `GET` | `/v1/schemas` | List OpenAPI component schema names |
| `GET` | `/v1/screenshot` | Capture a HUD-free 3D viewport screenshot and camera projection (h3d only) |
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
| `hasComponents` | `query` | `boolean` | No | Restrict results to spells for which the character currently carries all effective components. |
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
| `category` | `query` | `string` \| `null` | No | Comma-separated entity categories to include: `player`, `npc`, `vendor`, `monster`, `weapon`, `apparel`, `container`, `item`, `consumable`, `money`, `key`, `writable`, `healing_kit`, `mana_stone`, `door`, `portal`, `life_stone`, `chest`, `corpse`, `wand`, `tool`, `static_object`, `unknown`. Note: puzzle levers, switches, and triggers do not have a dedicated category and often appear under `door`, `item`, `static_object`, or `unknown`. |
| `container` | `query` | [`Guid`](#guid) \| `null` | No | Restrict results to entities directly contained inside this container GUID (e.g. a backpack or `InventoryView.openWorldContainer`). |
| `includeFacts` | `query` | `boolean` | No | When `true`, attaches derived gameplay `facts` (including `blocksMovement`, `isOpen`, `isLocked`, `useCapability`) to each returned `EntitySummary`, avoiding N+1 `entity-detail` round-trips. |
| `limit` | `query` | `integer` (uint) \| `null` | No | Maximum number of nearest entities to return (results are sorted by ascending `distanceToSelf`). |
| `maxDistance` | `query` | `number` (float) \| `null` | No | Maximum distance in meters from the local player. |
| `name` | `query` | `string` \| `null` | No | Case-insensitive substring match against the entity name. |
| `wcid` | `query` | `integer` (uint32) \| `null` | No | Exact Weenie Class ID (WCID) filter. |
| `worldOnly` | `query` | `boolean` | No | When `true`, restricts results to independent world-placed non-projectile entities (`container == null && wielder == null`, excluding carried/wielded gear, parent-attached child objects such as monster-held weapons, and in-flight spell/missile projectiles) before applying `limit`. |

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

### `GET /v1/housing`

Get player housing state, crystal profile, guest access, and search results

**Responses:** `200` → [`HousingView`](#housingview)

### `GET /v1/hud/bars`

**Get configured action bars and spell bar (h3d only).** Returns a read-only snapshot of the active character's configured h3d action bars (item shortcuts, named equipment loadouts, chat macros) and spell bar tabs.

**Responses:** `200` → [`HudBarsView`](#hudbarsview)

### `GET /v1/hud/chat-rules`

**Get active declarative chat-filter rules (h3d only).** Returns all active non-expired declarative chat-filter rules mirrored by h3d (with ID, namespace, channels, matcher, action, and remaining TTL) plus the maximum rule capacity.

**Responses:** `200` → [`HudChatRulesView`](#hudchatrulesview)

### `GET /v1/hud/markers`

**Get active 3D HUD markers (h3d only).** Returns all active non-expired 3D HUD markers mirrored by h3d (with ID, namespace, configured and remaining TTL, projected portal scope keys, and authoritative residency status) plus the maximum marker capacity.

**Responses:** `200` → [`HudMarkersView`](#hudmarkersview)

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

**Capture a HUD-free 3D viewport screenshot and camera projection (h3d only).** Captures the next WebGL2 3D world frame without 2D HUD overlays and returns `ScreenshotView` JSON containing base64-encoded `image/jpeg` bytes plus frame-atomic AC-space pinhole camera projection (`camera`, or `null` on non-world screens). Optional `maxWidth` and `quality` query parameters.

| Parameter | In | Type | Required | Description |
| --------- | -- | ---- | -------- | ----------- |
| `maxWidth` | `query` | `integer` (uint32) | No | Maximum image width in pixels (`64..=2560`, default `960`; aspect ratio preserved). |
| `quality` | `query` | `number` (float) | No | JPEG quality in `[0.1, 1.0]` (default `0.8`). |

**Responses:** `200` → [`ScreenshotView`](#screenshotview)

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

Manages outgoing (`grant`/`revoke`) and incoming (`list-received`/`clear-received`/
 `remove-received`) corpse-looting consent permissions (`action.kind`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`CorpseConsentCommandSpec`](#corpseconsentcommandspec) | Yes | — |

### `progression`

Spends XP to raise an attribute, vital, or trained/specialized skill, or spends skill
 credits to train a skill (`action.kind`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`ProgressionCommandSpec`](#progressioncommandspec) | Yes | — |

### `set-character-title`

Sets the active character's displayed title by `titleId` (see `titleSelection` on `GET /v1/self/sheet`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `titleId` | `integer` (uint32) | Yes | — |

### `suicide`

Forcibly kills the active character to return to their lifestone (`GameAction::Suicide`).

No additional fields beyond `kind: "suicide"`.

### `enter-pk-lite`

Opts the active character into PK-Lite status (`GameAction::EnterPkLite`).

No additional fields beyond `kind: "enter-pk-lite"`.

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
 Pass targeted spell recipients via `aim: { "kind": "normal", "selection": <guid> }`; when
 `aim.selection` is omitted (`null`), falls back to the frontend's active `set-selection`
 target when `ui.selection` is available.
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
| `posture` | [`RestPosture`](#restposture) | Yes | — |

### `cancel-rest-posture`

Cancels the current resting posture and stands up.

No additional fields beyond `kind: "cancel-rest-posture"`.

### `recall`

Initiates a recall to the specified `destination`.

 With `wait.until = "settled"`, settles once the recall completes its `portal-space` -&gt;
 `in-world` teleport (`outcome.kind == "lifecycle"`, `rejection == null`) or fails with a
 server `ErrorNotice` (e.g. `"You have moved too far."` / `"You're too busy!"`, `rejection`
 non-null). Retail lifestone/marketplace channels take ~15s before teleport (~16-19s total),
 so omitting `timeoutMs` defaults to `25_000` ms (do not pass a shorter timeout like
 `15_000` ms unless you intentionally want early timeout).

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

### `housing`

Queries, searches, pays for, or administers player housing (`action.kind`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`HousingCommandSpec`](#housingcommandspec) | Yes | — |

### `steer`

Starts physics-safe local steering toward a goal (entity, point, or heading).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `goal` | [`LocalSteeringGoal`](#localsteeringgoal) | Yes | — |
| `maxDurationMs` | `integer` (uint32) \| `null` | No | Optional overall safety timeout in milliseconds. (default `null`) |
| `stuckTimeoutMs` | `integer` (uint32) | No | Fail with `Stuck` if distance fails to decrease by &gt;= 0.15m within this window. (default `2000`) |

### `stop-movement`

Immediately stops all active movement, including local steering, manual drive pulses,
 server-directed `MoveToObject` / autonomous approaches, sticky targets, and targeted jumps.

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
| `horizontalSpeedOverride` | `number` (float) \| `null` | No | Optional decoupled horizontal launch speed in m/s (from `JumpToPreview.horizontalSpeedOverride`). Requires explicit `power` to be set. (default `null`) |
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

### `hud-upsert-chat-rules`

Upserts keyed declarative chat-filter rules evaluated locally in h3d (UI display only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `rules` | [`HudChatRuleSpec`](#hudchatrulespec)[] | Yes | — |

### `hud-clear-chat-rules`

Clears active declarative chat-filter rules (all rules when `namespace` is omitted/null) (h3d only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `namespace` | `string` \| `null` | No | Default `null` |

### `send-custom-opcode`

Sends a custom-server opcode payload strictly outside `holtburger-protocol`'s known opcode
 tables (`GameOpcode` / `GameActionOpcode`). Known retail opcodes are rejected.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `dataBase64` | `string` | Yes | — |
| `envelope` | [`OutgoingCustomOpcodeKind`](#outgoingcustomopcodekind) | Yes | — |
| `opcode` | `integer` (uint32) | Yes | — |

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

### `progression`

Evaluates one or more character progression intents (`raise`, `raise-max`, `train`) against
 current XP, skill credits, rank caps, and in-flight target guards (up to 64 intents per batch).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `intents` | [`ProgressionCommandSpec`](#progressioncommandspec)[] | Yes | — |

### `inventory`

Previews the exact consequence and legality of an `inventory` intent without mutating inventory.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `item` | [`Guid`](#guid) | Yes | Source identity; container transfers also accept accessible external contents. |
| `target` | [`InventoryTarget`](#inventorytarget) | Yes | User-selected target identity or equipment location. |

### `housing-payment`

Quotes or auto-fills carried pyreals/trade notes/items for a housing crystal purchase or maintenance payment.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `crystal` | [`Guid`](#guid) | Yes | — |
| `items` | [`Guid`](#guid)[] | No | Default `[]` |
| `operation` | [`HousingPreviewOperation`](#housingpreviewoperation) | No | Default `{"kind":"quote"}` |
| `purpose` | [`HousingPaymentPurpose`](#housingpaymentpurpose) | Yes | — |

### `raycast`

Casts up to 64 finite rays against static world geometry (terrain, dungeon shells, and in
 h3d static objects such as stairs/pillars/rocks). Set `includeDynamicDoors: true` to also
 test occlusion against solid closed dynamic doors (`category == door && blocksMovement`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `includeDynamicDoors` | `boolean` | No | When `true`, also tests ray occlusion against solid closed dynamic doors. (default `false`) |
| `rays` | [`RaycastSpec`](#raycastspec)[] | Yes | — |

### `sphere-sweep`

Sweeps a static-collision sphere from `from` to `to`.

 Note: `WorldPosition.coords.z` is feet/ground elevation. Passing raw ground positions
 without lifting `z` (or setting `heightOffset`) will immediately clip the ground or curbs.
 Pass `heightOffset` (e.g. `0.9`) to lift both endpoints uniformly above feet elevation.
 When `heightOffset` is omitted, an omitted `from` defaults to the player's feet `+ 0.5m`
 while explicit `from` and `to` are swept at their exact `coords.z`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `from` | [`WorldPosition`](#worldposition) \| `null` | No | Sweep start position (defaults to the local player's position). (default `null`) |
| `heightOffset` | `number` (float) \| `null` | No | Optional vertical offset in meters added to both `from.coords.z` and `to.coords.z` (must be finite and in `[-5.0, 10.0]`). Overrides the default `+0.5m` lift on an omitted `from` so both endpoints share the exact same lift above feet elevation. (default `null`) |
| `radius` | `number` (float) \| `null` | No | Sphere radius in meters (default `0.35`; must be finite and in `(0.01, 5.0]`). (default `null`) |
| `to` | [`WorldPosition`](#worldposition) | Yes | Sweep target position. |

### `path`

Computes a unified, portal-stitched 3D route between any indoor or outdoor `from` and `to`
 positions over lazily cached multi-span navigation tiles (and 24m macro terrain routing
 when an outdoor target lies outside resident landblocks, up to `8192m`).

 Handles indoor dungeons, outdoor terrain/buildings, seamless indoor &lt;-&gt; outdoor transitions
 (including cross-landblock buildings and low doorways), non-Euclidean underground tunnels,
 multi-story stairwells, and query-time dynamic closed doors with zero tile rebuild.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `allowWindowReach` | `boolean` | No | When `true` (default `false`), an outdoor caller targeting an indoor entity may stop at an exterior walkable point within `arrivalRadius` when the target cell (or a 1–2 hop portal neighbor) exposes an exterior service window with clear chest-height static LOS. (default `false`) |
| `arrivalRadius` | `number` (float) \| `null` | No | Optional horizontal arrival tolerance in meters around `to` (default `1.0`; finite in `[0.0, 8.0]`) — useful for behind-counter vendors or solid props/chests. (default `null`) |
| `avoidCellIds` | [`Guid`](#guid)[] \| `null` | No | Optional indoor EnvCell GUIDs (`0..=256`) to exclude from indoor routing. (default `null`) |
| `avoidPortals` | `boolean` | No | When `true` (default), avoids currently visible/retained non-target world portal trigger zones (portals covering `to` are automatically exempted). (default `true`) |
| `avoidPositions` | [`PathAvoidZoneSpec`](#pathavoidzonespec)[] \| `null` | No | Optional circular hazard/mob avoidance zones (`0..=64`) applied at query time. (default `null`) |
| `corridorCellIds` | [`Guid`](#guid)[] \| `null` | No | Optional indoor EnvCell GUID corridor (`1..=256`) constraining indoor search. (default `null`) |
| `from` | [`WorldPosition`](#worldposition) \| `null` | No | Start position (defaults to the local player's position). May be indoor or outdoor. (default `null`) |
| `includeDynamicDoors` | `boolean` | No | When `true` (default), treats currently visible/retained solid closed dynamic doors as obstacles (routing around open detours first, or reporting `blockedByDoor` when all routes pass through a closed door). (default `true`) |
| `maxDropHeight` | `number` (float) \| `null` | No | Maximum vertical drop (meters) allowed across authored indoor drop portals (default `0.0`, walkable-only; finite in `[0.0, 12.0]`). (default `null`) |
| `minSlopeNormalZ` | `number` (float) \| `null` | No | Minimum upward walkable surface normal Z (default retail `0.66417414`; finite in `(0.0, 1.0]`). (default `null`) |
| `to` | [`WorldPosition`](#worldposition) | Yes | Target position anywhere in the resident scene or outdoors within `8192m`. |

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
| `from` | [`WorldPosition`](#worldposition) \| `null` | No | Optional hypothetical grounded takeoff position (defaults to the local player's live pose). Enables verifying multi-hop ledge-to-ledge jump chains before taking the first jump. (default `null`) |
| `includeTrajectory` | `boolean` | No | When `true`, returns sampled `WorldPosition` points along the collision-simulated trajectory. (default `false`) |
| `normal` | [`Vector3`](#vector3) \| `null` | No | Optional walkable surface normal (e.g. from `raycast`); defaults to `(0, 0, 1)`. (default `null`) |
| `power` | `number` (float) \| `null` | No | Optional explicit jump power in `[0.001, 1.0]`; when omitted, auto-solves the lowest verified arc. (default `null`) |
| `target` | [`WorldPosition`](#worldposition) | Yes | Target surface position (outdoor or indoor cell `WorldPosition`). |

### `walkable-surfaces`

Extracts clearance-verified walkable static surfaces (indoor BSP ledges, bridges, pillars,
 outdoor wall tops/battlements) directly from resident 3D collision geometry.

 Clusters connected coplanar upward-facing faces (`normal.z >= 0.664`) into distinct landing
 pads and optionally evaluates `jump-to` reachability using the character's current Jump skill.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `cellIds` | [`Guid`](#guid)[] \| `null` | No | Optional indoor EnvCell GUIDs (`1..=64`, same landblock as `center`) to scan directly (for example, all cells in a vertical shaft). When omitted, scans resident geometry within `radius` around `center`. (default `null`) |
| `center` | [`WorldPosition`](#worldposition) \| `null` | No | Reference origin for radial/vertical windowing and distance sorting (defaults to the local player's current position). (default `null`) |
| `checkJumpReachable` | `boolean` | No | When `true`, pre-filters pads by ballistic jump range and runs the collision-backed `jump-to` solver from `from` (defaults to the player's current pose) to populate `jump`. (default `false`) |
| `clearanceRadius` | `number` (float) \| `null` | No | Horizontal standing clearance radius in meters verified above each pad (default `0.35`; finite in `[0.15, 1.0]`). (default `null`) |
| `from` | [`WorldPosition`](#worldposition) \| `null` | No | Optional hypothetical grounded takeoff position used when `checkJumpReachable: true` (defaults to the local player's live pose). (default `null`) |
| `limit` | `integer` (uint) \| `null` | No | Maximum clustered pads returned, sorted by ascending 3D distance from `center` (default `64`; `1..=256`). (default `null`) |
| `maxZOffset` | `number` (float) \| `null` | No | Optional maximum Z offset relative to `center.coords.z` (meters). (default `null`) |
| `minZOffset` | `number` (float) \| `null` | No | Optional minimum Z offset relative to `center.coords.z` (meters). (default `null`) |
| `radius` | `number` (float) \| `null` | No | Planar search radius in meters when `cellIds` is omitted (default `15.0`; finite in `[1.0, 48.0]`). (default `null`) |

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
#### `progression`

Fields from [`ProgressionPreview`](#progressionpreview) alongside `kind: "progression"`.
#### `inventory`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outcome` | [`InventoryPreviewView`](#inventorypreviewview) | Yes | — |
#### `housing-payment`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `outcome` | [`HousingPreviewOutcome`](#housingpreviewoutcome) | Yes | — |
#### `raycast`

Fields from [`RaycastPreview`](#raycastpreview) alongside `kind: "raycast"`.
#### `sphere-sweep`

Fields from [`SphereSweepPreview`](#spheresweeppreview) alongside `kind: "sphere-sweep"`.
#### `path`

Fields from [`PathPreview`](#pathpreview) alongside `kind: "path"`.
#### `outdoor-coords`

Fields from [`OutdoorCoordsPreview`](#outdoorcoordspreview) alongside `kind: "outdoor-coords"`.
#### `jump-to`

Fields from [`JumpToPreview`](#jumptopreview) alongside `kind: "jump-to"`.
#### `walkable-surfaces`

Fields from [`WalkableSurfacesPreview`](#walkablesurfacespreview) alongside `kind: "walkable-surfaces"`.

## Events

Delivered in order via `GET /v1/events?since=<seq>&waitMs=<ms>` or subscribed over `WS /v1/ws`.

**Event topics (`ApiEventTopic`):** `lifecycle`, `busy`, `confirmations`, `errors`, `vitals`, `enchantments`, `spellbook`, `character_sheet`, `entities_lifecycle`, `entities_facts`, `entities_health`, `appraisal`, `books`, `combat`, `magic`, `crafting`, `inventory`, `trade`, `vendor`, `housing`, `chat`, `social`, `movement`, `selection`, `hud`, `audio`, `automation`, `custom_opcodes`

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
| `weenieError` | `string` \| `null` | No | — |

### `confirmation-changed`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `confirmation` | [`ConfirmationView`](#confirmationview) \| `null` | No | — |

### `error-notice`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `itemGuid` | [`Guid`](#guid) \| `null` | No | Associated item GUID when the error originated from `InventoryServerSaveFailed`. |
| `message` | `string` | Yes | — |
| `source` | `string` | Yes | Origin of the error notice: `"wire"`, `"weenie"`, `"client"`, `"container"`, or `"chat"`. |
| `weenieError` | `string` \| `null` | No | — |

### `inventory-item-examined`

NPC examined an item given via `Give` (`TradeAiRefuseEmote`); item consumption may follow.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `item` | [`Guid`](#guid) | Yes | — |

### `world-container-closed`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |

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

### `progression-feedback`

Local progression dispatch or rejection feedback emitted on `character_sheet`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `feedback` | [`ProgressionFeedbackView`](#progressionfeedbackview) | Yes | — |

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

### `housing-updated`

Authoritative effective-home, crystal, access, or search snapshot update.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `housing` | [`HousingView`](#housingview) | Yes | — |

### `housing-crystal-opened`

Accepted housing crystal profile received after using a nearby house crystal.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `crystal` | [`HousingCrystalView`](#housingcrystalview) | Yes | — |

### `housing-payment-finished`

Terminal receipt for a `housing` `pay` submission.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `result` | [`HousingPaymentResultView`](#housingpaymentresultview) | Yes | — |

### `housing-management-finished`

Terminal receipt for a `housing` `manage` submission.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `result` | [`HousingManagementResult`](#housingmanagementresult) | Yes | — |

### `chat`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `channel` | `string` | Yes | — |
| `chatTypeId` | `integer` (uint32) \| `null` | No | Raw retail/custom `ChatMessageType` numeric ID when originating from a typed server text message. |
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

### `book-opened`

Full book/note metadata received after opening a readable object (`use-entity` / `use-item`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `book` | [`BookView`](#bookview) | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `name` | `string` | Yes | — |

### `book-page-updated`

Updated book state after a `read-book-page` response merged page text.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `book` | [`BookView`](#bookview) | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |

### `summon-ended`

Observed end of an active player summon (death or server removal).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `cause` | [`SummonEndCause`](#summonendcause) | Yes | — |
| `guid` | [`Guid`](#guid) | Yes | — |
| `owner` | [`Guid`](#guid) | Yes | — |

### `sound-cue`

Server-triggered sound cue bound to an emitting object (keyed by retail `SoundType`,
 e.g. `TriggerActivated = 156` / `0x9C` for pressure plates and switches).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `soundId` | `integer` (uint32) | Yes | — |
| `volume` | `number` (float) | Yes | — |

### `custom-opcode`

Incoming non-retail / unmodeled server opcode payload (`GameMessage::Unknown` or
 `GameEvent::Unknown`) emitted on `custom_opcodes`. Known retail opcodes are never emitted.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `dataBase64` | `string` | Yes | — |
| `envelope` | [`IncomingCustomOpcodeKind`](#incomingcustomopcodekind) | Yes | — |
| `opcode` | `integer` (uint32) | Yes | — |

## WebSocket protocol

Connect to `WS /v1/ws` to subscribe to event topics, multiplex queries and commands, and receive optional throttled motion frames.

### Client frames (`WsClientFrame`)

#### `query`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint64) | Yes | — |
| `query` | [`ApiQuery`](#websocket-queries) | Yes | — |

#### `preview`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint64) | Yes | — |
| `preview` | [`ApiPreviewRequest`](#previews) | Yes | — |

#### `command`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `command` | [`ApiCommand`](#commands) | Yes | — |
| `id` | `integer` (uint64) | Yes | — |
| `wait` | [`WaitPolicy`](#waitpolicy) | No | Default `{"until":"accepted"}` |

#### `subscribe`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint64) | Yes | — |
| `includeMotionHz` | `integer` (uint8) \| `null` | No | Optional live throttled motion feed rate in Hz (1..=15); never stored in the ring buffer. (default `null`) |
| `since` | `integer` (uint64) \| `null` | No | Optional starting sequence cursor for catch-up replay from the ring buffer. (default `null`) |
| `topics` | [`ApiEventTopic`](#apieventtopic)[] | No | Empty subscribes to all semantic topics. (default `[]`) |

### Server frames (`WsServerFrame`)

#### `response` — Reply correlated to a client `query`, `preview`, `command`, or `subscribe` frame. `result` matches the corresponding REST response shape, or `{ "subscribed": [...], "latestEventSeq": u64, "nextSeq": u64, "replayed": usize, "droppedBefore": u64 \| null }` for `subscribe`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `id` | `integer` (uint64) | Yes | — |
| `result` | `any` | Yes | — |

#### `error`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `error` | [`ApiError`](#apierror) | Yes | — |
| `id` | `integer` (uint64) | Yes | — |

#### `event`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `envelope` | [`ApiEventEnvelope`](#apieventenvelope) | Yes | — |

#### `motion`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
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
| `filter` | [`EntityFilter`](#entityfilter) | No | Default `{"category":null,"container":null,"includeFacts":false,"limit":null,"maxDistance":null,"name":null,"wcid":null,"worldOnly":false}` |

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

### `housing`

No additional fields beyond `kind: "housing"`.

### `social`

No additional fields beyond `kind: "social"`.

### `selection`

No additional fields beyond `kind: "selection"`.

### `waypoint`

No additional fields beyond `kind: "waypoint"`.

### `hud-markers`

No additional fields beyond `kind: "hud-markers"`.

### `hud-status`

No additional fields beyond `kind: "hud-status"`.

### `hud-bars`

No additional fields beyond `kind: "hud-bars"`.

### `hud-chat-rules`

No additional fields beyond `kind: "hud-chat-rules"`.

### `world-cells`

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `landblock` | [`Guid`](#guid) \| `null` | No | Default `null` |

### `content-spells`

Spell list selectors shared by all Live API transports.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `hasComponents` | `boolean` | No | Restrict results to spells for which the active character currently carries all effective formula components (accounting for foci, infused augmentations, and prismatic tapers). (default `false`) |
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
  Fields: `key`: \[`integer` (uint32), `integer` (uint32)\]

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

**Values:** `"lifecycle"`, `"busy"`, `"confirmations"`, `"errors"`, `"vitals"`, `"enchantments"`, `"spellbook"`, `"character_sheet"`, `"entities_lifecycle"`, `"entities_facts"`, `"entities_health"`, `"appraisal"`, `"books"`, `"combat"`, `"magic"`, `"crafting"`, `"inventory"`, `"trade"`, `"vendor"`, `"housing"`, `"chat"`, `"social"`, `"movement"`, `"selection"`, `"hud"`, `"audio"`, `"automation"`, `"custom_opcodes"`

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
| `movementPolicy` | [`MovementPolicyView`](#movementpolicyview) | Yes | Core movement composition policy (`"physical"` for 3D swept collision/jumps, `"navigation"` for reduced point-containment noclip). |
| `schemaHash` | `string` \| `null` | No | Deterministic 16-hex-char fingerprint of the canonicalized OpenAPI 3.1 contract (matches `GET /v1/openapi.json`'s `ETag`). Changes automatically whenever any route, command, preview, event, or schema field changes. |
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

### AttackDoneOutcomeView

Resolved semantic classification of a server `AttackDone` event.

- `"repeat-ready"` — Normal shot completed; server auto-repeat continues.
- `"sequence-ended"` — Attack sequence ended cleanly (stop/retire, target died/unavailable, or idle).
- `"interrupted"` — Recoverable interruption while still desiring an available target; retry scheduled.
- `"failed"` — Terminal rejection or retry budget exhausted; engagement returned to idle.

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

### BookPageOutcome

Settlement outcome of `read-book-page`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `authorName` | `string` | Yes | — |
| `book` | [`Guid`](#guid) | Yes | — |
| `error` | `string` \| `null` | No | — |
| `pageIndex` | `integer` (uint32) | Yes | — |
| `text` | `string` \| `null` | No | — |

### BookPageView

One page entry inside a book, note, or scroll (`EntityDetail.book.pages`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `authorName` | `string` | Yes | — |
| `index` | `integer` (uint32) | Yes | Zero-based page index accepted by `read-book-page`. |
| `text` | `string` \| `null` | No | Page body text once fetched (`null` when only page metadata has arrived so far). |

### BookView

Authoritative book, note, or scroll contents populated after opening (`use-entity` / `use-item`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `authorName` | `string` \| `null` | No | — |
| `inscription` | `string` \| `null` | No | — |
| `pageCount` | `integer` (uint) | Yes | — |
| `pages` | [`BookPageView`](#bookpageview)[] | Yes | — |

### BusyOperationKind

- `"use"` \| `"use-with-target"` \| `"spell-cast"` \| `"buy"` \| `"sell"`
- `"housing-purchase"` — Purchase reconciled from item consumption and matching ownership.
- `"housing-maintenance"` — Maintenance reconciled from item consumption and matching credited progress.
- `"housing-management"` — Serialized implicit-home administration; abandonment also removes the deed.
- `"recall"` — Server-channeled recall confirmed by recall broadcast and completed on `PlayerTeleport`.

### BusyOperationOutcome

Settlement outcome of a busy operation (`use-entity`, `cast-spell`, `recall`, `salvage`, etc.).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `error` | `string` \| `null` | No | — |
| `locked` | `boolean` \| `null` | No | Present and `true` when `use-entity` failed because the target door or container is locked. |
| `messages` | `string`[] | No | Server system/portal messages observed while this busy operation was in flight. |
| `openedContainer` | `boolean` \| `null` | No | Present when `use-entity` targeted a closed world container (chest or corpse): `true` if the container opened (`InventoryView.openWorldContainer == guid`), `false` if the server refused or did not open it. |
| `operation` | [`BusyOperationKind`](#busyoperationkind) | Yes | — |
| `succeeded` | `boolean` | Yes | — |
| `teleported` | `boolean` \| `null` | No | — |
| `timedOut` | `boolean` | Yes | — |
| `weenieError` | `string` \| `null` | No | Protocol refusal variant name when the server rejected the operation with a `WeenieError` (for example `"YouMustCompleteQuestToUsePortal"` or `"YoureTooBusy"`). |

### CellPortalView

One portal connecting an indoor EnvCell to an adjacent cell or the outdoor surface.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `center` | [`Vector3`](#vector3) | Yes | Geometric centroid of the portal aperture polygon in landblock-local coordinates. |
| `dropHeight` | `number` (float) \| `null` | No | Downward vertical drop distance in meters when `traversal == "drop"`, allowing callers to distinguish safe short hops from tall pit drops. Omitted for `"walk"` and `"none"`. |
| `floorCenter` | [`Vector3`](#vector3) | Yes | Walkable threshold point projected onto the doorway sill (`center.x`, `center.y`, `minZ + 0.15`). |
| `height` | `number` (float) | Yes | Vertical height span (`maxZ - minZ`) of the portal aperture in meters. |
| `inwardNormal` | [`Vector3`](#vector3) \| `null` | No | Unit horizontal XY vector `(nx, ny, 0.0)` pointing from the outdoor threshold *into* this indoor EnvCell when `isOutdoor == true` (allowing callers to step `1.5-3.0m` inside along `floorCenter + inwardNormal * d` even for thin entrance frames). Omitted for indoor-to-indoor portals and purely vertical roof shafts. |
| `isOutdoor` | `boolean` | Yes | True when this doorway exits to the outdoor landblock surface (`otherCellId` is `null`). |
| `minZ` | `number` (float) | Yes | Minimum Z elevation among the portal aperture vertices (sill elevation). |
| `otherCellId` | [`Guid`](#guid) \| `null` | No | Target indoor EnvCell GUID in the same landblock, or `null` when `isOutdoor` is `true`. |
| `traversal` | [`PortalTraversalKind`](#portaltraversalkind) | Yes | Derived traversal classification (`"walk"`, `"drop"`, `"ledge"`, or `"none"`) combining aperture dimensions with floor-continuity probing in the resident collision scene. |
| `vertices` | [`Vector3`](#vector3)[] | Yes | Ordered doorway polygon corners in landblock-local coordinates. |
| `walkable` | `boolean` | Yes | True strictly when `traversal == "walk"` (continuous floor within step-up/step-down tolerance so `steer` can cross without hitting ledge edge protection). Drop-offs (`"drop"`), windows, transom slivers, and ceiling shafts report `false`. |
| `width` | `number` (float) | Yes | Maximum horizontal width span of the portal aperture in meters. |

### CellTopologyView

One indoor EnvCell's origin, visibility links, and doorway portals (`GET /v1/world/cells`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `cellId` | [`Guid`](#guid) | Yes | — |
| `floorPoint` | [`Vector3`](#vector3) \| `null` | No | Verified walkable interior floor point inside this cell (`null` for floorless air/shaft cells). Prefer this over `origin` when targeting `path`, since `origin` can sit inside solid rock on curved cave elbows, mid-air over pits, or outside thin archways. |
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
| `maxRanks` | `integer` (uint32) | Yes | Maximum XP ranks allowed by the portal XP table (190 in vanilla EoR). |
| `nextRankXp` | `integer` (uint32) \| `null` | No | Cumulative total XP required to reach `ranks + 1` (subtract `spentXp` for remaining XP), or `null` at cap. |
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

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `character` | [`Guid`](#guid) \| `null` | No | Character GUID to carry into component target edits, when a character is available. |

- `pending`
- `ready`
  Fields: `components`: `integer` (uint32)[], `ingredients`: [`SpellIngredientView`](#spellingredientview)[] \| `null`
- `failed`
  Fields: `detail`: `string`

### CharacterTitleOutcome

Settlement outcome of `set-character-title`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `error` | `string` \| `null` | No | — |
| `succeeded` | `boolean` | Yes | — |
| `titleId` | `integer` (uint32) | Yes | — |

### CharacterVitalView

One character vital pool (`CharacterSheetView.vitals`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `base` | `integer` (uint32) | Yes | — |
| `breakdown` | [`VitalBreakdownView`](#vitalbreakdownview) | Yes | — |
| `buffedMax` | `integer` (uint32) | Yes | — |
| `current` | `integer` (uint32) | Yes | — |
| `maxRanks` | `integer` (uint32) | Yes | Maximum XP ranks allowed by the portal XP table (196 in vanilla EoR). |
| `nextRankXp` | `integer` (uint32) \| `null` | No | Cumulative total XP required to reach `ranks + 1` (subtract `spentXp` for remaining XP), or `null` at cap. |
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
- `server-command`: Sends a server chat command over local `Talk` using the server's `@` prefix. Accepts `/cmd ...`, `@cmd ...`, or bare `cmd ...` and normalizes to `@cmd ...` so callers do not have to remember wire-level `@` translation, while `say` remains literal local speech. Rejects empty or prefix-only strings with `invalid_request`.
  Fields: `command`: `string`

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

### CloseContainerOutcome

Settlement outcome of `close-container`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `guid` | [`Guid`](#guid) | Yes | — |
| `settledBy` | `string` | Yes | `"closed"`, `"already-closed"`, or `"aborted"`. |

### CombatFeedbackDetail

Typed combat feedback payload emitted by `ApiEvent::CombatFeedback`.

- `attack-done`
  Fields: `error`: `string` \| `null`, `ok`: `boolean`, `outcome`: [`AttackDoneOutcomeView`](#attackdoneoutcomeview)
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
- `spell-damage`: Confirmed outgoing spell/periodic damage reported via server combat text.
  Fields: `amount`: `integer` (uint32), `criticalHit`: `boolean`, `message`: `string`
- `spell-resisted`: Confirmed outgoing or incoming spell resistance reported via server combat text.
  Fields: `message`: `string`, `selfResisted`: `boolean`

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
| `recentAttackers` | [`Guid`](#guid)[] | No | Living, world-placed hostile entities currently targeting the local player or observed attacking/damaging the player within the last 15 seconds, sorted closest first. (default `[]`) |
| `state` | [`ClientCombatControlState`](#clientcombatcontrolstate) | Yes | — |
| `target` | [`Guid`](#guid) \| `null` | No | — |

### CommandOutcome

Discriminated settlement outcome carried by `CommandResponse.outcome` when `wait.until = "settled"`.

- `busy`
- `appraisal`
- `book-page`
- `progression`
- `character-title`
- `item-use`
- `vendor-trade`
- `housing-payment`
- `housing-management`
- `housing-query`
- `auto-merge`
- `close-container`
- `navigation`
- `jump`
- `lifecycle`
- `combat-mode`
- `inventory`
- `equipment-set`

### CommandRequest

Request envelope for `POST /v1/command`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `command` | [`ApiCommand`](#commands) | Yes | — |
| `wait` | [`WaitPolicy`](#waitpolicy) | No | Default `{"until":"accepted"}` |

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
  Fields: `quantities`: \[`integer` (uint32), `integer` (uint32)\][]
- `clear`: Remove the targets currently known to core for this character.

### ComponentTargets

Saved targets for the active character, independent of vendor and catalog availability.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `character` | [`Guid`](#guid) | Yes | — |
| `maxTarget` | `integer` (uint32) | Yes | — |
| `targets` | \[`integer` (uint32), `integer` (uint32)\][] | Yes | Item template and restock quantity pairs. |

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
| `pendingItemCount` | `integer` (uint) | Yes | Number of server-announced items inside this container whose `CreateObject` descriptions have not materialized yet (`0` once all container contents are populated). |
| `usedItemSlots` | `integer` (uint) | Yes | Occupied ordinary-item slots (`slotKind: "item"`), matching `itemCapacity` (e.g. `102` in `Pack0`), including any announced items whose `CreateObject` has not arrived yet. |
| `usedPackSlots` | `integer` (uint) | Yes | Occupied pack slots (`slotKind: "container"` or `"foci"`, i.e. side packs and Spell Foci), matching `packCapacity` (e.g. `7` in `Pack0`). |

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

Outgoing (`grant`/`revoke`) and incoming (`list-received`/`clear-received`/`remove-received`)
 corpse-looting consent operations.

 Note: `list-received` asks the server to print incoming permissions as system chat text rather
 than returning a structured roster packet.

- `grant`: Permit `playerName` to loot your corpses.
  Fields: `playerName`: `string`
- `revoke`: Revoke `playerName`'s permission to loot your corpses.
  Fields: `playerName`: `string`
- `list-received`: Ask the server to print incoming corpse permissions received from other players in system chat.
- `clear-received`: Clear all incoming corpse permissions received from other players.
- `remove-received`: Discard an incoming corpse permission received from `playerName`.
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

 Flattens [`EntitySummary`] fields (including `guid`, `name`, `position`, and `facts`) directly
 at the top level alongside appraisal profiles, cached `inspection`, opened `book` contents,
 and optional raw `properties`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `armorProfile` | `any` | No | — |
| `bodyPosition` | [`WorldPosition`](#worldposition) \| `null` | No | Simulated/rendered spatial body pose (`SpatialScene`), or `null` when contained, equipped, or without a registered spatial body. |
| `book` | [`BookView`](#bookview) \| `null` | No | Opened book/note/scroll metadata and fetched pages, populated after opening the object. |
| `category` | `string` | Yes | — |
| `container` | [`Guid`](#guid) \| `null` | No | — |
| `creatureProfile` | `any` | No | — |
| `distanceToSelf` | `number` (float) \| `null` | No | — |
| `facts` | [`EntityFactsView`](#entityfactsview) \| `null` | No | Derived client gameplay facts (populated on `GET /v1/entities` when `includeFacts=true`, and always populated on `GET /v1/entities/{guid}`). |
| `guid` | [`Guid`](#guid) | Yes | — |
| `healthFraction` | `number` (float) \| `null` | No | Target health fraction in `[0.0, 1.0]`; `null` on remote creatures until selected/targeted (retail AC only reports creature health on demand). |
| `inspection` | [`ObjectInspectionView`](#objectinspectionview) \| `null` | No | Full server appraisal inspection view, populated once this entity has received a successful server appraisal (`request-appraisal`); `null` before appraisal. |
| `isDead` | `boolean` | Yes | — |
| `isHostile` | `boolean` | Yes | — |
| `isRare` | `boolean` | Yes | True when server-authored item properties mark this entity as a rare drop (purple rare icon underlay `0x06005B0C` in `CreateObject`, or positive `RareId`). |
| `isTargetingSelf` | `boolean` | Yes | True when this living entity's active motion (`stickyTarget` or `MoveToObject` / `TurnToObject` directive) is currently targeting the local player. |
| `isVendor` | `boolean` | Yes | — |
| `name` | `string` | Yes | — |
| `position` | [`WorldPosition`](#worldposition) | Yes | Last server-authoritative entity position (`Entity::position`). |
| `properties` | [`EntityPropertiesView`](#entitypropertiesview) \| `null` | No | — |
| `scale` | `number` (float) \| `null` | No | Non-default visual scale factor (`DefaultScale`), omitted when equal to `1.0`. |
| `spellBook` | `integer` (uint32)[] | Yes | — |
| `stackCount` | `integer` (uint32) \| `null` | No | — |
| `wcid` | `integer` (uint32) \| `null` | No | — |
| `weaponProfile` | [`WeaponProfileView`](#weaponprofileview) \| `null` | No | — |
| `wielder` | [`Guid`](#guid) \| `null` | No | — |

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
| `isLocked` | `boolean` \| `null` | No | Lock state when known from appraisal (`PropertyBool::Locked`) or a failed-open lock sound; `null` before appraisal or an open attempt. |
| `isOpen` | `boolean` \| `null` | No | Open state on doors and containers. On world-placed doors this is derived from live `!blocksMovement` (since remote lever/timer toggles update `PhysicsState::ETHEREAL` without re-broadcasting appraised `PropertyBool::Open`); on non-door containers it uses `PropertyBool::Open` when present. |
| `itemCapacity` | `integer` (uint32) \| `null` | No | — |
| `lockDifficulty` | `integer` (int32) \| `null` | No | Lockpicking resistance (`PropertyInt::ResistLockpick`) when the entity is known to be locked (`isLocked == true`) and appraised; omitted otherwise. |
| `lockTool` | [`LockToolFacts`](#locktoolfacts) \| `null` | No | — |
| `ownedByPlayer` | `boolean` | Yes | — |
| `packCapacity` | `integer` (uint32) \| `null` | No | — |
| `reportsCollisions` | `boolean` | Yes | `true` when this world-placed entity has `PhysicsState::REPORT_COLLISIONS` active (not hidden). Combined with `!blocksMovement` on a non-portal/non-door `static_object`, this identifies visible server collision-trigger volumes such as lava hotspots (`"Mag-Ma!"`) and visible pressure plates, distinguishing them from passive decorative props. |
| `summonOwner` | [`Guid`](#guid) \| `null` | No | — |
| `useCapability` | [`ItemUseCapability`](#itemusecapability) | Yes | — |
| `worldContainerContent` | `boolean` | Yes | — |

### EntityFilter

Filter parameters for `GET /v1/entities` and `ApiQuery::Entities`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `category` | `string` \| `null` | No | Comma-separated entity categories to include: `player`, `npc`, `vendor`, `monster`, `weapon`, `apparel`, `container`, `item`, `consumable`, `money`, `key`, `writable`, `healing_kit`, `mana_stone`, `door`, `portal`, `life_stone`, `chest`, `corpse`, `wand`, `tool`, `static_object`, `unknown`. Note: puzzle levers, switches, and triggers do not have a dedicated category and often appear under `door`, `item`, `static_object`, or `unknown`. (default `null`) |
| `container` | [`Guid`](#guid) \| `null` | No | Restrict results to entities directly contained inside this container GUID (e.g. a backpack or `InventoryView.openWorldContainer`). (default `null`) |
| `includeFacts` | `boolean` | No | When `true`, attaches derived gameplay `facts` (including `blocksMovement`, `isOpen`, `isLocked`, `useCapability`) to each returned `EntitySummary`, avoiding N+1 `entity-detail` round-trips. (default `false`) |
| `limit` | `integer` (uint) \| `null` | No | Maximum number of nearest entities to return (results are sorted by ascending `distanceToSelf`). (default `null`) |
| `maxDistance` | `number` (float) \| `null` | No | Maximum distance in meters from the local player. (default `null`) |
| `name` | `string` \| `null` | No | Case-insensitive substring match against the entity name. (default `null`) |
| `wcid` | `integer` (uint32) \| `null` | No | Exact Weenie Class ID (WCID) filter. (default `null`) |
| `worldOnly` | `boolean` | No | When `true`, restricts results to independent world-placed non-projectile entities (`container == null && wielder == null`, excluding carried/wielded gear, parent-attached child objects such as monster-held weapons, and in-flight spell/missile projectiles) before applying `limit`. (default `false`) |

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
| `unknown` | [`UnknownEntityPropertiesView`](#unknownentitypropertiesview) \| `null` | No | Custom-server / non-retail properties keyed by decimal numeric property ID; omitted when empty. |

### EntitySummary

Compact summary row returned by `GET /v1/entities`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `bodyPosition` | [`WorldPosition`](#worldposition) \| `null` | No | Simulated/rendered spatial body pose (`SpatialScene`), or `null` when contained, equipped, or without a registered spatial body. |
| `category` | `string` | Yes | — |
| `container` | [`Guid`](#guid) \| `null` | No | — |
| `distanceToSelf` | `number` (float) \| `null` | No | — |
| `facts` | [`EntityFactsView`](#entityfactsview) \| `null` | No | Derived client gameplay facts (populated on `GET /v1/entities` when `includeFacts=true`, and always populated on `GET /v1/entities/{guid}`). |
| `guid` | [`Guid`](#guid) | Yes | — |
| `healthFraction` | `number` (float) \| `null` | No | Target health fraction in `[0.0, 1.0]`; `null` on remote creatures until selected/targeted (retail AC only reports creature health on demand). |
| `isDead` | `boolean` | Yes | — |
| `isHostile` | `boolean` | Yes | — |
| `isRare` | `boolean` | Yes | True when server-authored item properties mark this entity as a rare drop (purple rare icon underlay `0x06005B0C` in `CreateObject`, or positive `RareId`). |
| `isTargetingSelf` | `boolean` | Yes | True when this living entity's active motion (`stickyTarget` or `MoveToObject` / `TurnToObject` directive) is currently targeting the local player. |
| `isVendor` | `boolean` | Yes | — |
| `name` | `string` | Yes | — |
| `position` | [`WorldPosition`](#worldposition) | Yes | Last server-authoritative entity position (`Entity::position`). |
| `scale` | `number` (float) \| `null` | No | Non-default visual scale factor (`DefaultScale`), omitted when equal to `1.0`. |
| `stackCount` | `integer` (uint32) \| `null` | No | — |
| `wcid` | `integer` (uint32) \| `null` | No | — |
| `wielder` | [`Guid`](#guid) \| `null` | No | — |

### EquipmentBindingSpec

Intentionally omits `deny_unknown_fields` because `HudLoadoutBinding` (`GET /v1/hud/bars`)
 carries extra display fields (`slots`, `name`) that callers are documented to pass straight
 through into `apply-equipment-set`. Both `item` and `equipMask` are required with no defaults.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `equipMask` | `integer` (uint32) | Yes | Raw AC `EquipMask` bitflags (copy from `GET /v1/equipment`; for single-item equipping without bitmasks, prefer `inventory` with `target.kind = "equip-preferred"`). |
| `item` | [`Guid`](#guid) \| `null` | No | Item GUID to equip, or `null` to unequip/leave the slot empty. |

### EquipmentSetOutcome

Settlement outcome of `apply-equipment-set`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `error` | `string` \| `null` | No | — |
| `satisfied` | `integer` (uint) | Yes | Number of requested bindings satisfied in live equipment state when settled. |
| `settledBy` | `string` | Yes | `"applied"`, `"already-equipped"`, or `"rejected"`. |
| `total` | `integer` (uint) | Yes | Total number of requested bindings. |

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

### ForwardObstructionKind

Primary category of obstruction found ahead of a grounded actor along a heading.

- `"steep-slope"` — Forward ground slope is steeper than retail's walkable threshold (`normal.z < 0.664`).
- `"closed-door"` — A solid, closed door entity directly blocks the forward heading.
- `"entity"` — A solid non-door world entity (creature, portal, or solid prop) blocks the forward heading.
- `"water"` — A whole-water landblock barrier or water boundary blocks forward travel.
- `"static-obstacle"` — Static world geometry (wall, building, rock, tree, or fence) blocks forward clearance.
- `"edge-drop"` — Grounded edge protection prevented stepping off a drop (`>= 1.2m` or missing floor ahead).
- `"unknown"` — Unable to isolate a single geometric obstruction along the attempted heading.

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

### HomeKnowledge

Effective-home query knowledge. Unqueried is distinct from an authoritative absence.

- `unqueried`: No home-query response has been accepted for this character.
- `none`: ACE replied to a home query with no effective home.
- `owned`: Full effective-home information, independent of the player's scene residency.
  Fields: `home`: [`HousingHome`](#housinghome)

### HousingAccessRecords

Retained permission facts do not establish which account character may administer them.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `allegiance` | [`HousingAllegianceAccess`](#housingallegianceaccess) \| `null` | No | Absent when an older wire format did not disclose allegiance rules. |
| `guests` | [`HousingGuestAccess`](#housingguestaccess)[] | Yes | Named guest entries; hash bucket metadata has no game permission meaning. |
| `publicEntry` | `boolean` | Yes | Public entry, distinct from storage permission. |
| `roommates` | [`Guid`](#guid)[] \| `null` | No | Account roommates, excluding the owner; absent when not disclosed by that wire version. |

### HousingAccessSnapshot

Access replacement state is independent of tab lifetime and query dispatch.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `generation` | `integer` (uint64) | Yes | Local effective-home epoch guards administrative requests against stale reviewed facts. |
| `records` | [`HousingAccessRecords`](#housingaccessrecords) \| `null` | No | Last accepted records, absent until queried or after home invalidation. |
| `refreshing` | `boolean` | Yes | Covers initialization, scheduled delays, and outstanding permission replies. |

### HousingAllegianceAccess

Versioned HAR provides these facts; legacy records leave the whole disclosure absent.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `entryAllowed` | `boolean` | Yes | Storage permission also implies entry, per server access flag construction. |
| `monarch` | [`Guid`](#guid) | Yes | Server-disclosed monarch; this is not the effective-home owner. |
| `storageAllowed` | `boolean` | Yes | Allegiance storage permission is explicitly disclosed. |

### HousingCommandSpec

Housing sub-commands accepted by `ApiCommand::Housing`.

- `refresh`: Queries the server for the active character/account's effective home.
- `query-access`: Requests the full guest/storage permission roster for the effective home.
- `search`: Searches available housing areas by `houseType` (`1=cottage`, `2=villa`, `3=mansion`, `4=apartment`).
  Fields: `houseType`: `integer` (uint32)
- `pay`: Submits a purchase or maintenance payment to an open nearby house `crystal` using carried `items`.
  Fields: `crystal`: [`Guid`](#guid), `items`: [`Guid`](#guid)[], `purpose`: [`HousingPaymentPurpose`](#housingpaymentpurpose)
- `manage`: Executes an administrative operation on the effective home (guests, storage, entry, boot, hooks, abandon).
  Fields: `operation`: [`HousingManagementActionSpec`](#housingmanagementactionspec)

### HousingCrystal

One crystal's authoritative profile; account relationship is classified in core.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `active` | `boolean` | Yes | Whether the server allows transactions at this dwelling. |
| `buy` | [`HousingRequirement`](#housingrequirement)[] | Yes | Validated purchase requirements with derived remaining amounts. |
| `crystal` | [`Guid`](#guid) | Yes | Crystal object used for wire payment actions. |
| `dwellingId` | `integer` (uint32) | Yes | Authored dwelling ID, distinct from the crystal object identity. |
| `houseType` | `integer` (uint32) | Yes | Raw house type, retaining unknown values. |
| `maintenanceFree` | `boolean` | Yes | Maintenance exemption disclosed by the crystal profile. |
| `maintenancePaid` | `boolean` | Yes | All maintenance requirements have been credited in this accepted profile. |
| `maxAllegianceRank` | `integer` (int32) | Yes | Maximum purchase allegiance rank; -1 is unbounded. |
| `maxLevel` | `integer` (int32) | Yes | Maximum purchase level; -1 is the wire's unbounded sentinel. |
| `minAllegianceRank` | `integer` (int32) | Yes | Minimum purchase allegiance rank; -1 is unbounded. |
| `minLevel` | `integer` (int32) | Yes | Minimum purchase level; -1 is the wire's unbounded sentinel. |
| `owner` | [`Guid`](#guid) | Yes | Owning character, or Guid::NULL when available. |
| `ownerName` | `string` | Yes | Display name of the owner, without inferring account identity. |
| `rent` | [`HousingRequirement`](#housingrequirement)[] | Yes | Validated maintenance requirements with derived remaining amounts. |
| `requiresMonarch` | `boolean` | Yes | Whether purchase requires a monarch. |

### HousingCrystalView

Crystal facts with the core-owned account relationship already resolved.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `crystal` | [`HousingCrystal`](#housingcrystal) | Yes | Accepted authoritative profile and payment requirements. |
| `ownership` | [`HousingOwnership`](#housingownership) | Yes | Account relationship, independent of server-specific action eligibility. |

### HousingGuestAccess

Named entry permission and optional storage grant, independent of nearby occupants.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `character` | [`Guid`](#guid) | Yes | Permitted character, not the house owner. |
| `name` | `string` | Yes | Server-provided name accepted by guest/storage/boot actions. |
| `storageAllowed` | `boolean` | Yes | This named guest can also use storage. |

### HousingHome

Own-home information; the wire contract does not disclose its owner or dwelling ID.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `boughtAt` | `integer` (uint32) \| `null` | No | Known landscape purchase date; ACE does not set apartment purchase dates. |
| `buy` | [`HousingRequirement`](#housingrequirement)[] | Yes | Historical purchase requirements. |
| `houseType` | `integer` (uint32) | Yes | Raw house type, retaining unknown types without inventing maintenance rules. |
| `maintenanceFree` | `boolean` | Yes | Maintenance exemption disclosed by the effective-home query. |
| `maintenancePaid` | `boolean` | Yes | True when every maintenance requirement has been satisfied. |
| `period` | [`HousingMaintenancePeriod`](#housingmaintenanceperiod) \| `null` | No | Known maintenance timing, absent for unknown house types. |
| `position` | [`WorldPosition`](#worldposition) | Yes | Exact home position, also retained for apartments without map presentation. |
| `rent` | [`HousingRequirement`](#housingrequirement)[] | Yes | Current-period maintenance requirements. |

### HousingMaintenancePeriod

Current maintenance interval and next deadline, calculated at the world boundary.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `end` | `integer` (uint64) | Yes | End of the current period, in Unix seconds. |
| `nextDue` | `integer` (uint64) \| `null` | No | Next due date; no date is due while maintenance is explicitly free. |
| `start` | `integer` (uint32) | Yes | Beginning of the server's current period, in Unix seconds. |

### HousingManagementActionSpec

Administrative action targeting the active character's effective home (`housing` `manage`).

- `add-guest`
  Fields: `name`: `string`
- `remove-guest`
  Fields: `name`: `string`
- `storage`
  Fields: `allowed`: `boolean`, `name`: `string`
- `public-entry`
  Fields: `enabled`: `boolean`
- `allegiance-entry`
  Fields: `enabled`: `boolean`
- `allegiance-storage`
  Fields: `enabled`: `boolean`
- `remove-all-guests`
- `add-all-storage`
- `remove-all-storage`
- `boot-guest`
  Fields: `name`: `string`
- `boot-everyone`
- `hooks`
  Fields: `enabled`: `boolean`
- `abandon`

### HousingManagementOutcome

Distinguish confirmed abandonment from dispatched requests and local uncertainty.

- `confirmed`: Fresh authority reports a changed or empty effective home after abandonment.
- `requested`: Dispatched administration; ordinary server feedback owns success or failure.
- `rejected`: Admission or structured server refusal.
  Fields: `reason`: `string`
- `unresolved`: Dispatch failure or missing abandonment evidence; never automatically resubmit.
  Fields: `reason`: `string`

### HousingManagementResult

Terminal outcome stays correlated independently of panel lifetime.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `generation` | `integer` (uint64) | Yes | Matches its reviewed home epoch. |
| `outcome` | [`HousingManagementOutcome`](#housingmanagementoutcome) | Yes | Exact terminal evidence classification. |
| `sequence` | `integer` (uint32) | Yes | Matches the submitted local sequence. |

### HousingOwnership

Relationship to a crystal owner; this does not grant management permissions.

- `"available"` — No owning character was disclosed.
- `"character"` — The current character owns this dwelling.
- `"account"` — Another character in this account's server roster owns the dwelling.
- `"other"` — The disclosed owner is outside the account roster.

### HousingPaymentConsumption

One physical source consumed for a quoted requirement.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `item` | [`Guid`](#guid) | Yes | Inventory object whose stack will be consumed or split. |
| `quantity` | `integer` (uint32) | Yes | Expected number of physical items consumed from that object. |
| `value` | `integer` (uint64) | Yes | Value consumed; denomination rounding may exceed the credited contribution. |

### HousingPaymentLine

Requirement-specific consumption and shortfall, in server requirement order.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `consumption` | [`HousingPaymentConsumption`](#housingpaymentconsumption)[] | Yes | Physical sources in ACE's consumption order. |
| `credited` | `integer` (uint32) | Yes | Contribution credited toward the outstanding requirement. |
| `effectivePaid` | `integer` (uint64) | Yes | Already-paid progress plus this draft's effective contribution, for compact progress UI. |
| `excess` | `integer` (uint64) | Yes | Consumed value exceeding credited value, including rounded-up trade notes. |
| `shortfall` | `integer` (uint32) | Yes | Remaining amount after this draft's contribution. |
| `sources` | [`Guid`](#guid)[] | Yes | All selected matching GUIDs in draft order, including sources not consumed. Requirement-row editing uses these identities rather than consumption amounts. |
| `wcid` | `integer` (uint32) | Yes | Requirement template; names and totals come from accepted housing facts. |

### HousingPaymentOutcome

Authoritative fulfillment differs from local dispatch and ordinary UseDone.

- `completed`: Every expected source consumption and housing contribution was observed.
- `partial`: Some evidence arrived, but the reviewed payment was not fully established.
  Fields: `reason`: `string`
- `rejected`: Admission or a housing-specific server error refused the request.
  Fields: `reason`: `string`
- `unresolved`: No fulfillment was established before local ownership ended.
  Fields: `reason`: `string`

### HousingPaymentPurpose

Which accepted crystal requirements the draft contributes toward.

- `"purchase"` — Full purchase coverage is required at submission.
- `"maintenance"` — Maintenance can accept a partial contribution.

### HousingPaymentQuote

Shared quote read by draft presentation and submission admission.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `complete` | `boolean` | Yes | True when this draft covers every outstanding requirement. |
| `contributes` | `boolean` | Yes | True when this draft would contribute at least one required item/value. |
| `lines` | [`HousingPaymentLine`](#housingpaymentline)[] | Yes | One result per requirement, including already-paid requirements. |

### HousingPaymentResultView

Correlated settlement receipt for `housing` `pay` (`ApiEvent::HousingPaymentFinished`),
 redacting core's internal UI toast-ownership flag.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `crystal` | [`Guid`](#guid) | Yes | — |
| `outcome` | [`HousingPaymentOutcome`](#housingpaymentoutcome) | Yes | — |
| `sequence` | `integer` (uint32) | Yes | — |

### HousingPendingManagementView

Active in-flight housing administrative request (`HousingView.pendingManagement`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `generation` | `integer` (uint64) | Yes | — |
| `operation` | [`HousingManagementActionSpec`](#housingmanagementactionspec) | Yes | — |
| `sequence` | `integer` (uint32) | Yes | — |

### HousingPendingPayment

Replacement-state admission survives HUD dismissal and subscriber recovery.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `crystal` | [`Guid`](#guid) | Yes | Interaction owning the submitted payment. |
| `purpose` | [`HousingPaymentPurpose`](#housingpaymentpurpose) | Yes | Submitted action shown while inventory mutation remains locked. |
| `sequence` | `integer` (uint32) | Yes | Correlation retained when a frontend replaces its local draft state. |

### HousingPreviewOperation

Draft editing is evaluated against current inventory and requirement facts.

- `quote`: Re-evaluate the existing physical selection without adding sources.
- `add`: Admit one physical source into the specified requirement row.
  Fields: `item`: [`Guid`](#guid), `wcid`: `integer` (uint32)
- `fill`: Fill only the specified requirement, preserving every existing source.
  Fields: `wcid`: `integer` (uint32)

### HousingPreviewOutcome

Selected objects and accounting, or a specific evaluation refusal.

- `ready`: Shortfalls remain visible rather than imply affordability.
  Fields: `items`: [`Guid`](#guid)[], `quote`: [`HousingPaymentQuote`](#housingpaymentquote), `unavailable`: `string`[]
- `rejected`: Current selection or interaction cannot be evaluated safely.
  Fields: `reason`: `string`

### HousingQueryOutcome

Settlement outcome of `housing` `refresh`, `query-access`, or `search`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `error` | `string` \| `null` | No | — |
| `housing` | [`HousingView`](#housingview) \| `null` | No | — |
| `succeeded` | `boolean` | Yes | — |

### HousingRequirement

Validated requirement and its single authoritative remaining-payment calculation.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `name` | `string` | Yes | Singular display name disclosed by the server. |
| `paid` | `integer` (uint32) | Yes | Amount the server has credited, including contributions by other players. |
| `pluralName` | `string` | Yes | Plural display name disclosed by the server. |
| `remaining` | `integer` (uint32) | Yes | Outstanding amount, capped at zero when the server credits excess payment. |
| `required` | `integer` (uint32) | Yes | Total amount required for this period or purchase. |
| `wcid` | `integer` (uint32) | Yes | Required item template; pyreal requirements can accept trade notes. |

### HousingSearchResults

Available locations describe areas; the server's total counts individual houses.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `areas` | [`Guid`](#guid)[] | Yes | Distinct location cells in server order, never precise crystal identities. |
| `houseType` | `integer` (uint32) | Yes | Raw searched HouseType, including unsupported future types as retained knowledge. |
| `totalAvailable` | `integer` (uint32) | Yes | Number of available houses, independent of area count. |

### HousingSearchSnapshot

Search results and pending type survive subscriber replacement without a window replay.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `pendingType` | `integer` (uint32) \| `null` | No | Current query type, distinct from the retained result's type. |
| `results` | [`HousingSearchResults`](#housingsearchresults) \| `null` | No | Most recently accepted areas with their explicitly disclosed house type. |

### HousingView

Complete housing snapshot returned by `GET /v1/housing` and `ApiEvent::HousingUpdated`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `access` | [`HousingAccessSnapshot`](#housingaccesssnapshot) | Yes | — |
| `crystal` | [`HousingCrystalView`](#housingcrystalview) \| `null` | No | — |
| `home` | [`HomeKnowledge`](#homeknowledge) | Yes | — |
| `pendingManagement` | [`HousingPendingManagementView`](#housingpendingmanagementview) \| `null` | No | — |
| `pendingPayment` | [`HousingPendingPayment`](#housingpendingpayment) \| `null` | No | — |
| `refreshing` | `boolean` | Yes | — |
| `search` | [`HousingSearchSnapshot`](#housingsearchsnapshot) | Yes | — |

### HudActionBar

One configured h3d action bar containing its occupied cells in slot order.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `cells` | [`HudActionBarCell`](#hudactionbarcell)[] | Yes | — |
| `id` | `integer` (uint32) | Yes | Stable 1-based bar identity from h3d. |
| `index` | `integer` (uint8) | Yes | Zero-based display order index (`0` = primary bar 1). |

### HudActionBarCell

One occupied cell inside an h3d action bar.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `content` | [`HudActionBarCellContent`](#hudactionbarcellcontent) | Yes | — |
| `slot` | `integer` (uint8) | Yes | Zero-based slot index within the bar (`0..=9`; `0` is key `1`, `9` is key `0`). |

### HudActionBarCellContent

Discriminated content of one occupied h3d action-bar cell.

- `item`: Curated inventory-backed item shortcut.
  Fields: `itemGuid`: [`Guid`](#guid), `mode`: [`HudItemActionMode`](#huditemactionmode), `name`: `string` \| `null`
- `loadout`: Named equipment loadout snapshot (`bindings` can be passed straight to `apply-equipment-set`).
  Fields: `bindings`: [`HudLoadoutBinding`](#hudloadoutbinding)[], `name`: `string`
- `chat-macro`: Named multi-line chat / slash-command macro.
  Fields: `lines`: `string`[], `name`: `string`

### HudAudioCue

Semantic non-diegetic UI attention chime identifier for `hud-play-cue`.

**Values:** `"info"`, `"success"`, `"warn"`, `"error"`, `"alert"`

### HudBarsView

Combined read-only snapshot of h3d's configured action bars and spell bar (`GET /v1/hud/bars`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `actionBars` | [`HudActionBar`](#hudactionbar)[] | Yes | — |
| `spellBar` | [`HudSpellBar`](#hudspellbar) | Yes | — |

### HudChatRuleAction

UI presentation action applied by a declarative chat-filter rule (never hides the underlying
 chat event from `LiveApiEngine` or other subscribers).

- `eat`: Suppress matching line(s) from h3d's chat window only.
- `style`: Prepend a display prefix to matching line(s) in h3d's chat window.
  Fields: `prefix`: `string`

### HudChatRuleMatch

Matching mode of a declarative chat-filter rule evaluated locally in h3d.

 Patterns are validated with linear-time regular expression syntax (no lookaround or
 backreferences).

- `line`: Match individual incoming chat lines against a regular expression.
  Fields: `pattern`: `string`
- `block`: Match a multi-line burst beginning with `startPattern` and ending on `endPattern`, `idleTimeoutMs` of silence on matching channels, or `maxLines`.
  Fields: `endPattern`: `string` \| `null`, `idleTimeoutMs`: `integer` (uint32), `maxLines`: `integer` (uint32) \| `null`, `startPattern`: `string`

### HudChatRuleSpec

One keyed declarative chat-filter rule (`hud-upsert-chat-rules`, `GET /v1/hud/chat-rules`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`HudChatRuleAction`](#hudchatruleaction) | Yes | UI presentation action applied when the rule matches. |
| `channels` | `string`[] | No | Optional lowercase channel names to match (empty matches all inbound chat channels). |
| `id` | `string` | Yes | Stable identifier within `namespace`; upserting the same ID replaces the rule in place. |
| `match` | [`HudChatRuleMatch`](#hudchatrulematch) | Yes | Line or multi-line block matcher evaluated locally in h3d. |
| `namespace` | `string` \| `null` | No | Optional logical group (e.g. `"oracle"`, `"spam"`) used for targeted clearing. |
| `ttlMs` | `integer` (uint32) \| `null` | No | Optional auto-expiration TTL in milliseconds (`250..=3_600_000`), or `null` / omitted for persistent rules. |

### HudChatRuleView

One active declarative chat-filter rule returned by `GET /v1/hud/chat-rules`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `action` | [`HudChatRuleAction`](#hudchatruleaction) | Yes | — |
| `channels` | `string`[] | No | — |
| `id` | `string` | Yes | — |
| `match` | [`HudChatRuleMatch`](#hudchatrulematch) | Yes | — |
| `namespace` | `string` \| `null` | No | — |
| `remainingTtlMs` | `integer` (uint32) \| `null` | No | — |
| `ttlMs` | `integer` (uint32) \| `null` | No | — |

### HudChatRulesView

Read-only snapshot of active declarative chat-filter rules (`GET /v1/hud/chat-rules`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `capacity` | `integer` (uint) | Yes | Maximum concurrently retained chat-filter rules before oldest entries are evicted. |
| `rules` | [`HudChatRuleView`](#hudchatruleview)[] | Yes | Active non-expired rules in ascending revision order (oldest first). |

### HudItemActionMode

Activation mode of an inventory-backed action-bar item shortcut.

- `"equipment"` — Toggles wearing/wielding the bound equipment item.
- `"direct"` — Uses the bound item directly without a secondary target.
- `"targeted"` — Uses the bound item against a target (e.g., mana stone, healing kit, lockpick).

### HudLoadoutBinding

One slot row inside a saved action-bar equipment loadout.

 Uses the same `item` and `equipMask` field names as `EquipmentBindingSpec` so callers can pass
 `bindings` directly to `apply-equipment-set`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `equipMask` | `integer` (uint32) | Yes | Raw AC `EquipMask` bitflags for this equipment row. |
| `item` | [`Guid`](#guid) \| `null` | No | Exact item GUID to equip in this slot, or `null` to explicitly clear/unequip the slot. |
| `name` | `string` \| `null` | No | Captured item label when `item` is present, or `null` for an unequip row. (default `null`) |
| `slots` | `string`[] | No | Decoded kebab-case `EquipMask` slot names (e.g. `["melee-weapon"]`, `["chest-armor"]`). (default `[]`) |

### HudMarkerGeometry

World-space 3D overlay primitive rendered via existing h3d WebGL2 overlay passes.

- `object`
- `object`
- `object`

### HudMarkerSpec

One keyed 3D HUD marker with an optional automatic expiration TTL.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `color` | `number` (float)[] | No | Linear RGBA color components in `[0.0, 1.0]`. (default `[0.20000000298023224,0.8500000238418579,1,0.8999999761581421]`) |
| `geometry` | [`HudMarkerGeometry`](#hudmarkergeometry) | Yes | — |
| `id` | `string` | Yes | Stable identifier within `namespace`; upserting the same ID replaces the marker in place. |
| `namespace` | `string` \| `null` | No | Optional logical group (e.g. `"nav"`, `"combat"`) used for targeted clearing. (default `null`) |
| `ttlMs` | `integer` (uint32) \| `null` | No | Auto-expiration duration in milliseconds (`250..=3_600_000`, default `60_000` when omitted), or `null` to persist until explicitly cleared, evicted by the 128-marker cap, or disconnected. (default `60000`) |

### HudMarkerView

One active 3D HUD marker returned by `GET /v1/hud/markers` and `ApiQuery::HudMarkers`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `color` | `number` (float)[] | Yes | — |
| `geometry` | [`HudMarkerGeometry`](#hudmarkergeometry) | Yes | — |
| `id` | `string` | Yes | — |
| `namespace` | `string` \| `null` | No | — |
| `remainingTtlMs` | `integer` (uint32) \| `null` | No | Remaining duration before expiration in milliseconds, or `null` when persistent. |
| `renderScopes` | `string`[] | Yes | Unique renderer portal scope key(s) projected for spatial markers in first-seen order (`"outdoor"` or `"0xXXXXXXXX"`), empty for entity-anchored markers. |
| `resident` | `boolean` | Yes | Whether the referenced entity GUID (for `entity`) or indoor EnvCell(s) (for indoor `ring`/`polyline`) are currently tracked/resident in authoritative world state (`true` for outdoor spatial markers). |
| `ttlMs` | `integer` (uint32) \| `null` | No | Configured TTL in milliseconds, or `null` when persistent. |

### HudMarkersView

Read-only snapshot of active 3D HUD markers (`GET /v1/hud/markers`, h3d only).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `capacity` | `integer` (uint) | Yes | Maximum concurrently retained markers before oldest entries are evicted. |
| `markers` | [`HudMarkerView`](#hudmarkerview)[] | Yes | Active non-expired markers in ascending revision order (oldest first). |

### HudSpellBar

Read-only snapshot of h3d's configured spell bar.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `selectedTab` | `integer` (uint8) | Yes | Active zero-based spell-bar tab index (`0..=9`). |
| `tabs` | [`HudSpellBarTab`](#hudspellbartab)[] | Yes | Tabs containing at least one bound spell, in ascending tab order. |

### HudSpellBarSlot

One occupied spell slot inside an h3d spell-bar tab.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `name` | `string` \| `null` | No | Resolved spell name from the spell catalog when loaded. |
| `slot` | `integer` (uint16) | Yes | Zero-based slot index within the tab (`0..=9` are keyboard-bound; `>= 10` overflow). |
| `spellId` | `integer` (uint32) | Yes | — |

### HudSpellBarTab

One spell-bar tab containing its occupied spell slots in slot order.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `slots` | [`HudSpellBarSlot`](#hudspellbarslot)[] | Yes | — |
| `tab` | `integer` (uint8) | Yes | Zero-based tab index (`0..=9`). |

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

### IncomingCustomOpcodeKind

Wire envelope carrying an incoming unknown / custom-server opcode.

- `"message"` — Top-level `GameMessage::Unknown(opcode, payload)`.
- `"game-event"` — Ordered `0xF7B0` `GameEvent::Unknown(opcode, payload)`.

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
| `isRare` | `boolean` | Yes | True when server-authored item properties mark this item as a rare drop (purple rare icon underlay `0x06005B0C` in `CreateObject`, or positive `RareId`). |
| `maxStackSize` | `integer` (uint32) \| `null` | No | — |
| `name` | `string` | Yes | — |
| `slotKind` | [`InventorySlotKind`](#inventoryslotkind) | Yes | Server-classified slot domain (`item`, `container`, `foci`, or `pending`). |
| `stackCount` | `integer` (uint32) \| `null` | No | — |
| `useCapability` | [`ItemUseCapability`](#itemusecapability) | Yes | — |
| `wcid` | `integer` (uint32) \| `null` | No | — |

### InventoryOutcome

Settlement outcome of `inventory` moves/equips/drops/pickups/splits.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `createdItem` | [`InventoryItemView`](#inventoryitemview) \| `null` | No | Newly created stack summary (including container GUID and stack count) when `inventory` performed a `split`. |
| `error` | `string` \| `null` | No | — |
| `item` | [`Guid`](#guid) | Yes | — |
| `settledBy` | `string` | Yes | `"updated"`, `"despawned"`, `"already-in-target"`, `"examined"`, or `"rejected"`. |
| `sourceStackCount` | `integer` (uint32) \| `null` | No | Remaining stack count on `item` after a `split`. |

### InventoryPreviewView

Result of `ApiPreviewRequest::Inventory` (normalized from core's `InventoryPreview`).

- `split`: Maximum split quantity currently allowed by free inventory capacity.
  Fields: `maxAmount`: `integer` (uint32)
- `noop`: Self-drop or whole-stack split requires no server command.
- `merge`: Exact quantity that fits into the destination stack.
  Fields: `amount`: `integer` (uint32)
- `move`: Positional container move or unequip.
- `drop`: Ground drop (including unequipping first if needed).
- `give`: Whole-stack give to a world recipient.
- `equip`: Equip action listing any currently equipped item GUIDs that would be displaced.
  Fields: `displaced`: [`Guid`](#guid)[]
- `swap`: Pack swap exchanging two carried container positions.
- `rejected`: Current state or rules prohibit this inventory intent.
  Fields: `reason`: `string`

### InventorySlotKind

Server-classified inventory slot domain occupied by a contained item.
 Distinguishes ordinary items (`item`) from pack-slot occupants (`container` and `foci`)
 so clients compute `Pack0` item vs pack capacity without guessing from item names.

- `"item"` — Ordinary inventory slot (counts toward `itemCapacity`, e.g. 102 in `Pack0`).
- `"container"` — Carried side-pack container (counts toward `packCapacity`, e.g. 7 in `Pack0`).
- `"foci"` — Spell focus occupying a backpack slot (counts toward `packCapacity`, not `itemCapacity`).
- `"pending"` — Containment is known, but ordered slot classification has not arrived yet.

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
| `projectileSupply` | [`ProjectileSupply`](#projectilesupply) | Yes | — |
| `pyreals` | `integer` (uint32) \| `null` | No | — |

### ItemUseCapability

Authored use shape, independent of the current target and character busy state.

- `"unavailable"` — Required public description facts have not arrived.
- `"unsupported"` — Public useability explicitly disallows use.
- `"direct"` — Use the source without a second object.
- `"salvage-tool"` — Authored Ust interaction; each frontend opens its own salvage workflow.
- `"targeted"` — A separate compatible target is required.

### ItemUseCompletionView

Terminal `UseDone` status for a guarded `use-item` command.

 Note: in Asheron's Call, crafting recipe mismatches and failed skill rolls complete with
 `weenieError: null` and communicate their result via crafting chat messages and item spawns.

- `completed`: Server returned `UseDone`.
  Fields: `errorMessage`: `string` \| `null`, `weenieError`: `string` \| `null`
- `rejected`: Rejected synchronously by local client admission before wire dispatch.
  Fields: `reason`: `string`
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
| `attempts` | `integer` (uint8) | Yes | Number of collision rollouts performed (`0` on pre-flight rejection, `1` for explicit power, `1..=17` for auto-solve). |
| `flightDurationMs` | `integer` (uint32) \| `null` | No | Predicted flight duration in milliseconds for the selected or best attempt. |
| `horizontalSpeedOverride` | `number` (float) \| `null` | No | Optional decoupled horizontal launch speed in m/s selected by auto-solve on deep downward drops (e.g. under low doorway lintels). Pass back alongside `power` on `jump-to` to replay the exact previewed trajectory. |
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
| `navigationDetail` | [`NavigationStallDetail`](#navigationstalldetail) \| `null` | No | Cold-path `navigation`-policy stall diagnosis populated when `outcome` is `stuck` or `timed-out` under reduced point-containment movement; omitted otherwise. |
| `outcome` | [`LocalNavigationOutcome`](#localnavigationoutcome) | Yes | — |
| `stuckDetail` | [`LocalNavigationStuckDetail`](#localnavigationstuckdetail) \| `null` | No | Cold-path obstruction diagnosis populated when `outcome` is `stuck` and a collision scene is available; omitted for all other outcomes. |

### LocalNavigationOutcome

Terminal outcome emitted once when a local steering operation ends.

**Values:** `"arrived"`, `"stuck"`, `"target-lost"`, `"timed-out"`, `"cancelled"`, `"superseded"`, `"interrupted-by-user"`, `"interrupted-by-server"`, `"teleported"`

### LocalNavigationStuckDetail

Cold-path obstruction diagnosis attached to `LocalNavigationFinished` on `Stuck`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `blockingEntity` | [`Guid`](#guid) \| `null` | No | Solid entity obstructing forward travel (e.g. closed door or blocking creature), when applicable. |
| `normal` | [`Vector3`](#vector3) \| `null` | No | Outward surface normal of the obstructing geometry or slope, when available. |
| `reason` | [`ForwardObstructionKind`](#forwardobstructionkind) | Yes | Primary obstruction category along the player's attempted heading. |

### LocalSteeringGoal

High-level local steering goal executed through `MovementSystem`.

- `move-to`: Steer toward a fixed world position and stop within `arrival_distance`.
  Fields: `arrivalDistance`: `number` (float), `destination`: [`WorldPosition`](#worldposition), `finalHeading`: `number` (float) \| `null`, `gait`: [`Gait`](#gait)
- `follow-path`: Steer continuously through an ordered sequence of waypoints (`1..=128`) without stopping at intermediate corners, settling only at the final waypoint. Straight and gentle bends honor `waypointRadius` directly; sharp indoor bends tighten clearance smoothly by chord sagitta (`<= 0.35m` lateral cut, floored at `0.45m`) and modulate `Run` down to `Walk` approaching/carving turns up to `65 deg` so high-Run characters round winding corridors without dead-stopping or backtracking. True hairpins (`> 65 deg`) pivot cleanly in place. The final waypoint settles within `arrivalDistance` with optional `finalHeading`.
  Fields: `arrivalDistance`: `number` (float), `finalHeading`: `number` (float) \| `null`, `gait`: [`Gait`](#gait), `waypointRadius`: `number` (float), `waypoints`: [`WorldPosition`](#worldposition)[]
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
| `remainingDistance` | `number` (float) \| `null` | No | Current distance to the active waypoint/goal when measurable. |
| `settled` | `boolean` | Yes | True when `Follow` is currently settled within range and awaiting target movement. |
| `waypointCount` | `integer` (uint) \| `null` | No | Total waypoint count when `goal` is `follow-path`; omitted otherwise. |
| `waypointIndex` | `integer` (uint) \| `null` | No | Zero-based active waypoint index when `goal` is `follow-path`; omitted otherwise. |

### LockToolFacts

Public tool classification and authored template knowledge for targeted lock interactions.

- `key`: Template grouping and use policy remain frontend concerns.
- `lockpick`: Authored additive template bonus; None means the WCID/property is unavailable.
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

### MissingSpellComponentView

One missing spell component deficit reported inside `SpellCastReadinessView`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `available` | `integer` (uint32) | Yes | Units currently carried or equipped. |
| `componentId` | `integer` (uint32) | Yes | Formula component ID from the effective spell formula. |
| `name` | `string` \| `null` | No | Component name from the static catalog, when available. |
| `required` | `integer` (uint8) | Yes | Units required for a single cast. |
| `wcid` | `integer` (uint32) | Yes | Item template WCID required in carried or equipped inventory. |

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

### MovementPolicyView

Core movement composition policy advertised by `GET /v1/info`.

- `"physical"` — Full 3D swept collision, grounded support, edge protection, and targeted jumps (`h3d`).
- `"navigation"` — Point-containment locomotion ignoring walls, doors, entities, and ledges (TUI).

### NavigationStallDetail

Cold-path stall diagnosis attached to `LocalNavigationFinished` when `navigation`-policy
 steering ends in `Stuck` or `TimedOut`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `candidatePosition` | [`WorldPosition`](#worldposition) \| `null` | No | Last uncommitted interpolation sample when different from the last committed pose. |
| `inVoid` | `boolean` | Yes | True while uncommitted interpolation remained outside any valid cell volume. |
| `unavailableOwner` | [`Guid`](#guid) \| `null` | No | Missing landblock owner when unloaded collision coverage blocked progress. |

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
| `position` | [`WorldPosition`](#worldposition) | Yes | Canonical outdoor `WorldPosition` (on `coords -> position` conversion, `coords.z` is sampled from resident terrain when `terrainResident` is `true`, or from the static terrain catalog when non-resident, falling back to `0.0` only if no terrain source is available; on `position -> coords`, preserves the caller's `coords.z`). |
| `terrainResident` | `boolean` | Yes | `true` when `coords` was resolved against resident terrain (`false` when sampled from the static terrain catalog or unavailable). |

### OutdoorCoordsView

Outdoor AC map coordinates corresponding to an outdoor `WorldPosition`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `alt` | `number` (float) | Yes | Elevation in world meters (`coords.z`). |
| `label` | `string` | Yes | Standard AC map notation (e.g. `"42.3N, 15.8E"`). |
| `lat` | `number` (float) | Yes | Signed unbiased latitude in degrees (North positive, South negative). |
| `lon` | `number` (float) | Yes | Signed unbiased longitude in degrees (East positive, West negative). |

### OutgoingCustomOpcodeKind

Wire envelope carrying an outgoing unknown / custom-server opcode.

- `"message"` — Top-level `GameMessage::Unknown(opcode, payload)`.
- `"game-action"` — Ordered `0xF7B1` `GameAction::Unknown(opcode, payload)`.

### PathAvoidZoneSpec

One circular hazard/avoidance zone accepted by `POST /v1/preview` (`kind: "path"`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `position` | [`WorldPosition`](#worldposition) | Yes | Center of the avoid zone (indoor or outdoor `WorldPosition`). |
| `radius` | `number` (float) \| `null` | No | Horizontal exclusion radius in meters (default `3.0`; finite in `[0.5, 25.0]`). (default `null`) |

### PathFailureReason

Structured diagnostic reason returned when [`PathResult::reachable`] is `false`.

- `"start-off-mesh"` — Start position could not be projected onto any resident walkable navmesh surface.
- `"goal-off-mesh"` — Target position could not be projected onto any walkable navmesh surface.
- `"blocked-by-door"` — All candidate routes are blocked by one or more currently solid closed doors.
- `"node-budget-exceeded"` — Search exhausted the expansion budget before reaching the goal.
- `"goal-unreachable"` — No walkable path exists connecting start and goal within the active constraints.

### PathPreview

Result of unified `ApiPreviewRequest::Path`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `blockedByDoor` | [`Guid`](#guid) \| `null` | No | Present when `includeDynamicDoors: true` and all routes are blocked by a currently visible/ retained solid closed dynamic door. |
| `dropWaypointIndices` | `integer` (uint)[] | No | Indices into `waypoints` where the path steps across a directed vertical drop portal. |
| `failureReason` | [`PathFailureReason`](#pathfailurereason) \| `null` | No | Present when `reachable` is `false`, identifying why no route was returned. |
| `macroRemainingDistance` | `number` (float) \| `null` | No | Remaining estimated macro distance (meters) from the final waypoint to `to` when `reachedGoal` is `false` and macro terrain routing ran. |
| `reachable` | `boolean` | Yes | `true` when a traversable route (full to `to`, or receding-horizon leg toward a far-field outdoor target) exists without hitting a currently visible/retained solid closed door. |
| `reachedGoal` | `boolean` | Yes | `true` when `waypoints` reach `to` (or within `arrivalRadius`); `false` when returning a receding-horizon resident frontier prefix toward a non-resident outdoor target, or when `reachable` is `false`. |
| `totalDistance` | `number` (float) | Yes | Total 3D polyline length of `waypoints` from `from` in meters. |
| `waypoints` | [`WorldPosition`](#worldposition)[] | Yes | Ordered, funnel-smoothed 3D `WorldPosition` waypoints ready for `steer` (`kind: "follow-path"`), capped at `128`. Each waypoint carries its exact owning `landblockId` (indoor `EnvCell` ID indoors, normalized outdoor cell ID outdoors). |

### PortalTraversalKind

How a grounded actor can traverse an indoor cell portal.

- `"walk"` — Continuous floor within step-up/step-down tolerance; `steer (move-to)` can walk across.
- `"drop"` — Open aperture with a vertical drop deeper than step-down height; retail edge protection blocks walking off it, so callers must use `jump-to` or choose an alternate `walk` route.
- `"ledge"` — Full doorway-sized open aperture leading from a pit/chasm onto a higher walkable far ledge (cannot be walked up from the pit floor, but identifies jumpable indoor chasm landings when paired with a `"drop"` edge on the opposite side).
- `"none"` — Non-traversable opening (window, narrow transom sliver, ceiling shaft, or high ledge).

### ProgressionCommandSpec

Character advancement intent accepted by `POST /v1/command` (`progression`) and `POST /v1/preview` (`progression`).

- `raise`: Spend XP to raise an attribute, vital, or trained/specialized skill by `ranks` (default `1`).
  Fields: `ranks`: `integer` (uint32), `target`: [`StatTargetView`](#stattargetview)
- `raise-max`: Spend available XP to raise an attribute, vital, or trained/specialized skill as many ranks as currently affordable.
  Fields: `target`: [`StatTargetView`](#stattargetview)
- `train`: Spend skill credits to train an untrained skill.
  Fields: `skill`: [`SkillType`](#skilltype)

### ProgressionEvaluationView

One quoted intent row returned by `ApiPreviewRequest::Progression`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `intent` | [`ProgressionCommandSpec`](#progressioncommandspec) | Yes | — |
| `outcome` | [`ProgressionQuoteOutcomeView`](#progressionquoteoutcomeview) | Yes | — |

### ProgressionFeedbackView

Local progression dispatch/rejection feedback emitted on `character_sheet`.

- `submitted`
  Fields: `target`: [`StatTargetView`](#stattargetview)
- `rejected`
  Fields: `intent`: [`ProgressionCommandSpec`](#progressioncommandspec), `reason`: `string`
- `dispatch-failed`
  Fields: `intent`: [`ProgressionCommandSpec`](#progressioncommandspec), `message`: `string`

### ProgressionOutcome

Settlement outcome of a `progression` command (`raise`, `raise-max`, or `train`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `creditsSpent` | `integer` (uint32) | Yes | — |
| `error` | `string` \| `null` | No | — |
| `previousRanks` | `integer` (uint32) | Yes | — |
| `resultingRanks` | `integer` (uint32) | Yes | — |
| `succeeded` | `boolean` | Yes | — |
| `target` | [`StatTargetView`](#stattargetview) | Yes | — |
| `training` | [`TrainingLevel`](#traininglevel) \| `null` | No | — |
| `xpSpent` | `integer` (uint32) | Yes | — |

### ProgressionPreview

Batched dry-run progression quote response (`POST /v1/preview` `progression`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `evaluations` | [`ProgressionEvaluationView`](#progressionevaluationview)[] | Yes | — |

### ProgressionQuoteOutcomeView

Evaluation outcome for one intent in `ProgressionPreview`.

- `available`
  Fields: `availableCredits`: `integer` (uint32), `availableXp`: `string`, `creditsSpent`: `integer` (uint32), `resultingRanks`: `integer` (uint32), `xpSpent`: `integer` (uint32)
- `unavailable`
  Fields: `reason`: [`ProgressionUnavailableView`](#progressionunavailableview)

### ProgressionUnavailableView

Typed reason a progression intent cannot currently be executed.

- `character-not-ready`
- `awaiting-target-update`
- `character-unavailable`
- `target-unavailable`
- `not-trainable`
- `already-trained`
- `skill-not-trained`
- `invalid-rank-count`
- `rank-cap`
- `insufficient-xp`
  Fields: `available`: `string`, `required`: `integer` (uint32)
- `insufficient-credits`
  Fields: `available`: `integer` (uint32), `required`: `integer` (uint32)
- `inconsistent-experience`

### ProjectileSupply

Reusable missile supply, independent of combat controls and HUD formatting.

- `pending`: Equipment or consumption facts are incomplete; never present this as zero.
  Fields: `appraisal`: [`Guid`](#guid) \| `null`
- `not-applicable`: No missile weapon is equipped.
- `finite`: Server-confirmed remaining projectiles, including a non-stackable single item.
  Fields: `count`: `integer` (uint32)
- `unlimited`: The equipped projectile source is confirmed not to be consumed by firing.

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
| `distance` | `number` (float) \| `null` | No | Hit distance from `from` in meters, or `null` on miss. |
| `entityGuid` | [`Guid`](#guid) \| `null` | No | Populated with the occluding door's GUID when `includeDynamicDoors: true` hit a closed door. |
| `hit` | `boolean` | Yes | `true` when the ray intersected static geometry or a blocking dynamic door before reaching `to`. |
| `normal` | [`Vector3`](#vector3) \| `null` | No | Unit surface normal at the hit point in AC coordinates (`+Z` up), or `null` on miss. |
| `position` | [`WorldPosition`](#worldposition) \| `null` | No | Normalized world position of the first hit (`landblockId` set to the hit indoor EnvCell or outdoor cell, ready to pass into markers/pathing), or `null` on miss. |
| `resolvedOrigin` | [`WorldPosition`](#worldposition) \| `null` | No | Actual starting pose when it differed from the caller's request — either because `from: null` was clamped below a low ceiling/lintel/sloped wall, or because an explicit indoor `from` fell outside `from.landblockId` into outdoors or another cell. Omitted on normal rays. |
| `uncovered` | `boolean` | Yes | `true` when part of the ray crossed an unloaded/uncovered landblock. |

### RaycastPoint

World point accepted by `POST /v1/preview` (`kind: "raycast"`).

 Accepts either a rotation-free `WorldPoint` (`{ landblockId, coords }`, such as
 `ScreenshotCameraView.position`) or a full `WorldPosition` (the optional `rotation` field is
 accepted and ignored so callers can also pass `self.position` or `entity.position` directly).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `coords` | [`Vector3`](#vector3) | Yes | — |
| `landblockId` | [`Guid`](#guid) | Yes | — |
| `rotation` | [`Quaternion`](#quaternion) \| `null` | No | — |

### RaycastPreview

Result of `ApiPreviewRequest::Raycast`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `results` | [`RaycastHitView`](#raycasthitview)[] | Yes | — |

### RaycastSpec

One ray segment for batch static collision raycasting (`POST /v1/preview` `raycast`).

 Rays automatically cross indoor EnvCell portals and indoor/outdoor building doorways along
 `from -> to`. Indoors, set `from.landblockId` to the EnvCell containing `from.coords` (when
 `from.coords` lies outside `from.landblockId`, placement recovers only if a single resident
 cell volume contains it).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `from` | [`RaycastPoint`](#raycastpoint) \| `null` | No | Start position; defaults to the local player's position + 1.5m eye height when omitted. (default `null`) |
| `to` | [`RaycastPoint`](#raycastpoint) | Yes | End target position in world coordinates. |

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

### RestPosture

Gameplay resting postures, distinct from similarly named social animations.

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

### ScreenshotCameraView

AC-space pinhole camera projection matching the exact frame captured by `GET /v1/screenshot`.

 To unproject a 0-indexed pixel `(u, v)` (top-left origin, pixel center `(u + 0.5, v + 0.5)`)
 into a unit ray direction in AC world axes (`+X` east, `+Y` north, `+Z` up):
 - `ndcX = ((u + 0.5) / width) * 2.0 - 1.0`
 - `ndcY = 1.0 - ((v + 0.5) / height) * 2.0`
 - `tanHalfFov = tan(fovYDeg * PI / 360.0)`
 - `dir = normalize(forward + right * (ndcX * tanHalfFov * aspect) + up * (ndcY * tanHalfFov))`

 Pass `position` directly as `from` and `{ landblockId: position.landblockId, coords: position.coords + dir * maxDistance }`
 as `to` in `POST /v1/preview` (`kind: "raycast"`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `aspect` | `number` (float) | Yes | Exact renderer projection aspect ratio (`renderWidth / renderHeight`), preserved even if `maxWidth` rounding introduces sub-pixel aspect drift between `width` and `height`. |
| `far` | `number` (float) | Yes | Far clip plane distance in meters. |
| `forward` | [`Vector3`](#vector3) | Yes | Unit camera forward axis in AC world space (`+X` east, `+Y` north, `+Z` up). |
| `fovYDeg` | `number` (float) | Yes | Vertical field of view in degrees. |
| `height` | `integer` (uint32) | Yes | Encoded image height in pixels (after `maxWidth` scaling). |
| `near` | `number` (float) | Yes | Near clip plane distance in meters. |
| `position` | [`WorldPoint`](#worldpoint) | Yes | Camera eye position in AC world space (`landblockId` is the eye's indoor EnvCell when indoors, or the outdoor landblock owner `0xXXXXFFFF` when outdoors). |
| `right` | [`Vector3`](#vector3) | Yes | Unit camera right axis in AC world space. |
| `up` | [`Vector3`](#vector3) | Yes | Unit camera up axis in AC world space. |
| `width` | `integer` (uint32) | Yes | Encoded image width in pixels (after `maxWidth` scaling). |

### ScreenshotQuery

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `maxWidth` | `integer` (uint32) | No | Maximum image width in pixels (`64..=2560`, default `960`; aspect ratio preserved). (default `960`) |
| `quality` | `number` (float) | No | JPEG quality in `[0.1, 1.0]` (default `0.8`). (default `0.800000011920929`) |

### ScreenshotView

Encoded HUD-free 3D viewport screenshot and frame-atomic camera projection (`GET /v1/screenshot`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `camera` | [`ScreenshotCameraView`](#screenshotcameraview) \| `null` | No | Frame-atomic AC-space camera projection for the rendered world frame, or `null` when captured on a non-world screen (such as character selection). |
| `contentType` | `string` | Yes | MIME type of the encoded image (e.g. `"image/jpeg"`). |
| `dataBase64` | `string` | Yes | Standard base64-encoded image bytes. |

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
| `spellComponentsRequired` | `boolean` | Yes | Whether the server requires carried spell components for casting (`false` when `PropertyBool::SpellComponentsRequired = false` is replicated for componentless casting). |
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

Static skill metadata from `SkillTable` with retail EoR credit costs.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `description` | `string` | Yes | — |
| `id` | `integer` (uint32) | Yes | — |
| `name` | `string` | Yes | — |
| `specializedCost` | `integer` (int32) | Yes | Skill credit cost to upgrade from Trained to Specialized. |
| `trainedCost` | `integer` (int32) | Yes | Skill credit cost to train from Untrained to Trained (`0` for always-trained skills such as `ArcaneLore`, `Jump`, `Run`, `Loyalty`, `MagicDefense`, and `Salvaging`). |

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
| `maxRanks` | `integer` (uint32) | Yes | Maximum XP ranks allowed for the current training level (0 untrained/unusable, 208 trained, 226 specialized). |
| `nextRankXp` | `integer` (uint32) \| `null` | No | Cumulative total XP required to reach `ranks + 1` (subtract `spentXp` for remaining XP), or `null` when untrained/unusable or at cap. |
| `ranks` | `integer` (uint32) | Yes | — |
| `skillType` | [`SkillType`](#skilltype) | Yes | — |
| `specializedCost` | `integer` (uint32) | Yes | Skill credit cost to upgrade from Trained to Specialized. |
| `spentXp` | `integer` (uint32) | Yes | — |
| `trainedCost` | `integer` (uint32) | Yes | Skill credit cost to train from Untrained to Trained (`0` for always-trained skills such as `ArcaneLore`, `Jump`, `Run`, `Loyalty`, `MagicDefense`, and `Salvaging`). |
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
- `untargeted`: Deliberately cast without an external recipient; self-targeted spells still target the caster.

### SpellCastReadinessView

Live character prerequisites for casting an inspected spell right now.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `hasCasterEquipped` | `boolean` | Yes | Whether a casting implement (`EquipMask::CASTER`) is currently equipped. |
| `hasComponents` | `boolean` \| `null` | No | Whether carried/equipped inventory satisfies every component in the effective formula (accounting for foci, infused-school augmentations, and prismatic tapers; `null` while formula, component catalog, or inventory rosters are pending). |
| `inMagicMode` | `boolean` | Yes | Whether the character is currently in `"magic"` combat mode. |
| `known` | `boolean` \| `null` | No | Whether the character knows this spell (`null` before spellbook login state arrives). |
| `missingComponents` | [`MissingSpellComponentView`](#missingspellcomponentview)[] \| `null` | No | Missing component deficits when `hasComponents` is `false`; omitted when all required components are present or readiness is pending. |
| `sufficientMana` | `boolean` \| `null` | No | Whether current mana is at least the spell's `baseMana` (`null` if spell metadata is absent). |

### SpellCastingRoute

Recipient source for an ordinary spellbook cast, independent of UI selection.

- `"self-target"` — The caster is the recipient, regardless of selection.
- `"untargeted"` — The spell is cast without an object recipient.
- `"selected-target"` — The caller must supply its selected object.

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
| `castingRoute` | [`SpellCastingRoute`](#spellcastingroute) | Yes | Decoded targeting route (`self-target`, `untargeted`, or `selected-target`). |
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
| `hasComponents` | `boolean` | No | Restrict results to spells for which the character currently carries all effective components. (default `false`) |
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
  Fields: `name`: `string`, `scope`: [`SquelchScope`](#squelchscope)
- `remove`
  Fields: `guid`: [`Guid`](#guid), `scope`: [`SquelchScope`](#squelchscope)

### SquelchGlobalView

Global squelch filter summary (`SquelchView.globals`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `coverage` | `string` | Yes | — |
| `name` | `string` | Yes | — |

### SquelchScope

Target scope; the owning player's list always belongs to one character.

- `"account"` — Every character on the target account.
- `"character"` — Only the named target character.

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

### SummonEndCause

Observed reasons a summon stopped participating; removal does not prove death.

- `"death"` — An accepted health or movement observation established death.
- `"server-removal"` — The server removed the current incarnation from client tracking.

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

### UnknownEntityPropertiesView

Non-retail / custom-server raw property maps keyed by decimal numeric property ID.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `bools` | map of `boolean` | No | — |
| `dids` | map of [`Guid`](#guid) | No | — |
| `floats` | map of `number` (double) | No | — |
| `iids` | map of [`Guid`](#guid) | No | — |
| `int64s` | map of `integer` (int64) | No | — |
| `ints` | map of `integer` (int32) | No | — |
| `strings` | map of `string` | No | — |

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

Detailed formula, vitae, and modifier breakdown for a vital.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `finalization` | [`StatFinalizationView`](#statfinalizationview) | Yes | — |
| `formula` | [`AttributeFormulaBreakdownView`](#attributeformulabreakdownview) \| `null` | No | — |
| `modifiers` | [`ModifierBreakdownView`](#modifierbreakdownview) | Yes | — |
| `vitae` | `number` (float) | Yes | — |

### VitalType

**Values:** `"Health"`, `"Stamina"`, `"Mana"`

### WaitPolicy

Optional waiting behavior for `POST /v1/command` and WS `command` frames.

 Commands with async runtime/server settlement under `until = "settled"` are `select-character`,
 `logout`, `recall`, `set-combat-mode`, `inventory`, `apply-equipment-set`, `auto-merge-container`,
 `close-container`, `use-entity`, `use-item`, `request-appraisal`, `steer` (`move-to`/
 `follow-path`/`approach`/`face-heading`/`face-entity`), `jump-to`, `cast-spell`, and
 `vendor-trade`; other commands return `settled: false` immediately upon admission
 (`outcome: null`).

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `timeoutMs` | `integer` (uint32) \| `null` | No | Optional timeout in milliseconds when `until = "settled"` (capped at `30_000`). When omitted, defaults to `25_000` for `recall` and teleport `cast-spell`s (whose channel / portal transition can take ~16-19s) and `10_000` for all other commands. |
| `until` | [`WaitUntil`](#waituntil) | No | Default `"accepted"` |

### WaitUntil

**Values:** `"accepted"`, `"settled"`

### WalkableSurfaceJumpView

Jump-reachability summary attached to a `WalkableSurfaceView` when `checkJumpReachable: true`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `apexZ` | `number` (float) \| `null` | No | Maximum body Z altitude reached along the simulated arc. |
| `landedPosition` | [`WorldPosition`](#worldposition) \| `null` | No | Predicted touchdown surface position (when verified or a close miss was simulated). |
| `power` | `number` (float) \| `null` | No | Lowest verified jump power in `[0.001, 1.0]` when reachable. |
| `reachable` | `boolean` | Yes | `true` iff a collision-verified jump arc lands on this pad. |
| `reason` | [`TargetedJumpUnreachableReason`](#targetedjumpunreachablereason) \| `null` | No | Structured reason when `reachable == false`. |

### WalkableSurfaceView

One clearance-verified walkable landing pad returned by `ApiPreviewRequest::WalkableSurfaces`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `area` | `number` (float) | Yes | Approximate planar (XY) area of the clustered pad in square meters. |
| `boundsMax` | [`Vector3`](#vector3) | Yes | Maximum AABB corner of the pad in `position.landblockId`'s landblock coordinate frame. |
| `boundsMin` | [`Vector3`](#vector3) | Yes | Minimum AABB corner of the pad in `position.landblockId`'s landblock coordinate frame. |
| `jump` | [`WalkableSurfaceJumpView`](#walkablesurfacejumpview) \| `null` | No | Jump reachability from `from` (or current pose), populated when `checkJumpReachable: true`. |
| `normal` | [`Vector3`](#vector3) | Yes | Average unit upward surface normal (`normal.z >= 0.664`, ready for `jump-to`). |
| `position` | [`WorldPosition`](#worldposition) | Yes | Representative clearance-verified standing point on the pad (ready for `jump-to`). |

### WalkableSurfacesPreview

Result of `ApiPreviewRequest::WalkableSurfaces`.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `surfaces` | [`WalkableSurfaceView`](#walkablesurfaceview)[] | Yes | Clustered landing pads sorted by ascending 3D distance from `center`. |
| `truncated` | `boolean` | Yes | `true` when more valid pads were discovered than `limit`. |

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

### WorldPoint

Rotation-free Asheron's Call world point (`landblockId` + local `coords`).

 Used by API surfaces where orientation has no meaning (e.g. ground ring centers and polyline
 vertices). Indoors, `landblockId` is an EnvCell GUID (`0xXXXX0100..=0xXXXXFFFE`); outdoors, it
 is an outdoor landblock/cell GUID.

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `coords` | [`Vector3`](#vector3) | Yes | — |
| `landblockId` | [`Guid`](#guid) | Yes | — |

### WorldPosition

| Field | Type | Required | Description |
| ----- | ---- | -------- | ----------- |
| `coords` | [`Vector3`](#vector3) | Yes | — |
| `landblockId` | [`Guid`](#guid) | Yes | — |
| `rotation` | [`Quaternion`](#quaternion) | No | Default `{"w":1,"x":0,"y":0,"z":0}` |
