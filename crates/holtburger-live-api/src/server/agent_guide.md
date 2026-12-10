## Discovering the Exact Schema (Save Tokens)

`GET /v1/openapi.json` is the authoritative OpenAPI 3.1 contract. Inspect individual schemas instead of loading the full document:

- List schema names: `GET /v1/schemas` (offline: `api schema`).
- Fetch one schema: `GET /v1/schema/{name}` (case-insensitive, offline: `api schema <Name>`) — e.g. `ApiCommand`, `ApiPreviewRequest`, `ApiPreviewResponse`, `ApiQuery`, `ApiEvent`, `EntitySummary`, `CharacterSheetView`, `WsClientFrame`, `WsServerFrame`.
- List routes: inspect top-level `paths` keys in `GET /v1/openapi.json`.

## Interaction Rhythm

- **Lifecycle & discovery**: `DiscoveryRecord.lifecycle` (`api instances --json`) and `GET /v1/info` `lifecycle` share kebab-case `LifecyclePhase` strings (`"in-world"`, `"portal-space"`, `"character-selection"`, etc.).
- **Reads (`GET /v1/...`)** and **Previews (`POST /v1/preview`)** are pure read-only snapshots/checks; every preview response is tagged by `"kind"`.
- **Commands (`POST /v1/command`)** take `wait`: `until: "accepted"` returns on admission; `until: "settled"` waits for async completion (`timeoutMs` capped at `30000`). For >30s walks, use `"accepted"` and watch `navigation-finished`. For `recall` (~16–19s retail channel), omit `timeoutMs` (defaults to `25000` ms; never pass `15000` ms).
- **Events**: long-poll `GET /v1/events?since=<seq>&waitMs=<ms>` (optional `topics`) or connect to `WS /v1/ws` for live subscriptions, multiplexed requests, and opt-in throttled motion frames.
- **Co-op control**: Human input always interrupts automation steering. When paused, automation commands return `automation_paused` (local `h3d.hud` and `/api say` remain active).

## Asheron's Call Mental Model & Gotchas

- **Coordinates & unsigned IDs**: Outdoors use N/S/E/W coords (`outdoorCoords` on `/v1/self`; convert via `preview` `outdoor-coords` — note `z == 0.0` when `terrainResident: false`). Indoors use cell-local `(x, y, z)` (`landblockId` = room `cellId`). Because `landblockId` is unsigned `u32` (high IDs set bit 31), coerce bitwise masks with `>>> 0` in JS/TS. `guid` fields are decimal `u32`.
- **Indoor topology (`GET /v1/world/cells`)**: Filter `portal.walkable === true` for walking and steer to `portal.floorCenter` (never mid-doorway `portal.center`). `traversal === "ledge"` (`walkable: false`) marks jumpable indoor chasms (verify with `preview` `jump-to`); `"none"` marks windows/transoms. Outdoor exits have `isOutdoor === true`, `otherCellId: null`, and horizontal unit `inwardNormal` pointing *into* the EnvCell (step inside via `floorCenter + inwardNormal * 2.0`).
- **Entities vs. inventory**:
  - Pass `worldOnly=true` on `GET /v1/entities` (or WS `filter.worldOnly: true`) to drop carried/wielded gear, monster-held attachments, and projectiles *before* `limit` truncation. Pass `includeFacts=true` to avoid N+1 `entity-detail` calls.
  - `position` is server-authoritative; `bodyPosition` is client-simulated (contained/equipped items have `distanceToSelf: null` and `bodyPosition: null`).
  - `GET /v1/inventory` returns all carried containers/items plus any currently open chest/corpse — skip `container.guid === openWorldContainer` when checking owned items.
  - Rare drops have `isRare: true` on `EntitySummary` and `InventoryItemView` pre-appraisal and emit a `system` chat line `"<Killer> has discovered the <Item>!"`.
- **Crafting, item use & pickup busy window**: `preview` `item-use-target` checks client bitmasks/ownership/lockpick chance only — recipes are server-authoritative, so `eligible: true` does not prove a recipe exists. Settled `use-item`, `inventory` `split`, and `auto-merge-container` return carried-item diffs (`spawnedItems`/`updatedItems`/`removedItems`/`createdItem`). Server pickup animations can keep the character briefly busy after `pickup` settles; if the next `give`/`inventory` returns `settledBy: "rejected"` with a busy error (`"You're too busy!"`), wait ~400 ms and retry.
- **Spell components & vendor restocking**:
  - Query `GET /v1/content/spells?known=true&include=effectiveComponents` (add `hasComponents=true` to filter to castable stock; requery `pending` formulas after inventory arrives). `POST /v1/preview` `spell-inspection` reports `readiness.hasComponents` and `missingComponents`.
  - Saved targets live at `GET /v1/self/component-targets` and update via `set-component-targets` (target `0` removes an entry).
  - Open a vendor with `use-entity` / `use-item` (`until: "settled"` drains `VendorUpdated` so `GET /v1/vendor` is ready), preview restock with `preview` `vendor` + `fill: {}`, inspect `shortfalls`/`budgetReached`, and submit `outcome.fill.draft` via `vendor-trade`.
- **Doors, levers, chests, corpses & portals**:
  - Doors with `facts.useCapability == "unsupported"` require a lever/switch/key (levers may classify as `door`, `item`, `static_object`, or `unknown`; lockpicks are `key`).
  - On doors, `facts.blocksMovement` and `facts.isOpen` (`!blocksMovement`) are authoritative pre-appraisal; `facts.isLocked` stays `null` until appraised or a failed open is observed (`facts.lockDifficulty` exposes `ResistLockpick`). Switches toggle open doors shut — verify live state right before pulling.
  - Settled `use-entity` on a closed chest/corpse reports `outcome.openedContainer` (`false` + server refusal in `outcome.error` if locked/denied) and drains announced item spawns so `GET /v1/inventory` is populated immediately (`ContainerView.pendingItemCount` tracks any remaining in-flight items).
  - Out-of-range `use-entity` runs server approach without obstacle avoidance — `steer` close first around obstacles/cliffs. Portal summoning right after teleporting may hit `"You have been teleported too recently."` (~4–5 s backoff).
- **Chat, emotes, fellowship & `h3d.hud`**:
  - `ui-print` is client-local; `chat` transmits to the server (Unicode punctuation is normalized to ASCII). `soul-emote` requires `peace` mode and fails during sheathing — wait ~1–1.5 s after `set-combat-mode: "peace"` settles. Set `ShareFellowshipLoot` via `set-character-option` on the leader *before* `fellowship create`.
  - Users can message bots locally via `/api say` or `/bot` (`user-message` on `automation`, works while paused). In `h3d` chat, `42.3N, 15.8E` renders as a waypoint link and `[Label](0xHEX)` renders as an entity link.
  - When `h3d.hud` is advertised, `hud-toast` (with optional `cue`), TTL 3D `hud-upsert-markers`, `hud-set-waypoint` / `GET /v1/hud/waypoint`, markdown `hud-set-status` / `GET /v1/hud/status`, read-only `GET /v1/hud/bars` (loadout `bindings` pass straight into `apply-equipment-set`), `hud-play-cue`, and `GET /v1/screenshot` are available even while paused.

## Navigation, Jumps & Combat

- **Targeted jumps**: Preview with `preview` `jump-to` (`landedPosition` is first impact — character may coast slightly further) and execute with `command` `jump-to` (`until: "settled"` settles on `jump-finished`). Omitting `power` auto-solves the lowest ceiling-safe arc (including safe `>= 1.2 m` downward drops) and returns `accepted: false` (`rejected-unreachable` or `rejected-airborne`) without interrupting an in-flight jump. Check `airborne` / `jump` on `GET /v1/self`.
- **Indoor pathing**: Call `preview` `indoor-path` and pass `waypoints` to `steer` `follow-path`. With `includeDynamicDoors: true` (default), it routes around PVS-visible solid closed doors; if every route is blocked, it returns `reachable: false`, `blockedByDoor`, and an approach prefix stopping ~1.5 m short of the door. When `maxDropHeight > 1.5` uses a drop, `dropWaypointIndices` marks pre-drop lips (`follow-path` to lip, then `jump-to` next waypoint). Physical (`h3d`) clients enforce edge protection on drops `>= 1.2 m` (require `jump-to`); `holtburger-cli` steps straight down.
- **Outdoor pathing**: Call `preview` `outdoor-path` (works up to 8.2 km via `content.macro-terrain`) and pass `waypoints` to `steer` `follow-path`. When `reachedGoal: false`, follow the frontier carrot and re-query with the same `to` as landblocks stream in. Use `avoidPositions` to skirt hostiles/hazards and `minSlopeNormalZ: 0.72` for extra cliff margin (physical edge protection triggers at `normal.z < 0.664`). Because `coords.z` is feet elevation, pass `heightOffset` (e.g. `0.9`) on `sphere-sweep`. Outdoor `move-to` checks range/progress/arrival in XY. On `outcome: "stuck"`, branch on `stuckDetail.reason` (`steep-slope`, `closed-door`, `entity`, `water`, `static-obstacle`, `edge-drop`).
- **Combat & LoS**: Use `GET /v1/combat` `recentAttackers` and `EntitySummary.isTargetingSelf` for defensive combat without pulling idle adjacent rooms. Targeted `cast-spell` takes `aim: { kind: "normal", selection: <guid> }` (omitting `selection` falls back to active `set-selection`). `self.navigation.settled` briefly flips `true` between waypoints — don't trigger stationary combat during inter-hop gaps while racing timed doors. Batch chest-height `raycast` (`includeDynamicDoors: true`) for spell/missile LoS; restrict mobile casts while running to forward targets so casting does not turn the runner around. Verify required corpse loot (excluding `openWorldContainer`) before taking one-way portals.
