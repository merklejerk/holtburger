---
title: 'Server asset overlays'
description: 'Automatic custom asset packs for modded servers, plus the AC Asset Overlay v1 specification.'
section: 'Startup'
---

<script>
import Downloads from '#lib/components/Downloads.svelte';
import OverlayFlowDiagram from '#lib/components/OverlayFlowDiagram.svelte';
</script>

Server asset overlays let custom Asheron's Call servers deliver modified or newly authored DAT records (models, textures, icons, spells, audio, landblocks, and dungeons) over HTTP or HTTPS without modifying or duplicating your base game-data folder.

<OverlayFlowDiagram />

## How overlays work for players

- **Your base DATs stay untouched.** Holtburger keeps one clean base installation (`client_portal.dat`, `client_cell_1.dat`, `client_local_English.dat`, or `assets.hba`) and layers each server's custom packs on top in memory for that session.
- **Automatic discovery.** By default, servers use **Auto (`.well-known`)**: when the launcher opens, Holtburger quietly checks each saved server in the background for a published manifest at `/.well-known/ac-assets.json`. Vanilla servers without overlays launch with no prompts or extra steps.
- **Incremental, deduplicated caching.** Each pack is cached locally by its SHA-256 hash. Returning to a server with no new patches downloads zero bytes; when a server publishes a small rollup update, only the new pack is fetched and old unreferenced packs are cleaned up automatically.
- **No executable code.** Overlay packs contain only raw Asheron's Call DAT record blobs, verified against strict path, hash, and size limits before mounting.

## Configure overlays in the launcher

Edit a server in the launcher and expand **Advanced** to choose its **Asset overlays** mode:

- **Auto (`.well-known`):** Probe `https://<host>/.well-known/ac-assets.json` (falling back to `http://` only on TLS or connection failure). If no manifest is hosted, launch normally with base assets.
- **Custom manifest URL:** Fetch an explicit `http://` or `https://` URL to a server's `manifest.json`. If the URL is unreachable or invalid, Holtburger reports the error rather than silently ignoring it.
- **Disabled:** Never probe or apply HTTP overlays for this server.

If a manifest or pack download fails at launch, Holtburger lets you choose **Retry**, **Use Cached Overlays** (when a complete previously downloaded set is available on disk), **Play Without Overlays** (strictly base assets only), or **Cancel**.

To inspect or clear downloaded packs across all servers, open **App settings → Content** in the launcher and use **Clear cache** under **Server asset cache**.

### Local testing with `--overlay`

Server operators and developers can also mount local `.hba` overlay files directly in both the 3D client and [World Explorer](/holtburger/3d/explorer/) by passing repeatable `--overlay <path>` arguments (highest precedence first).

---

## AC Asset Overlay v1 specification

This specification is intentionally minimal and client-agnostic so any Asheron's Call client, third-party launcher, or DAT patcher can implement it using standard HTTP, JSON, and ZIP libraries.

### 1. Discovery

Clients locate a server's manifest using either:

1. An explicit `http://` or `https://` manifest URL configured by the user or a server list, or
2. Well-known fallback discovery on the game server host: `https://<host>/.well-known/ac-assets.json`, falling back to `http://<host>/.well-known/ac-assets.json` only when HTTPS fails at the transport/TLS layer (not on HTTP `404`/`403`/`410`).

### 2. Manifest format (`manifest.json`)

The manifest is a UTF-8 JSON object:

```json
{
  "schema": 1,
  "packs": [
    {
      "url": "packs/core-v1.zip",
      "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
      "bytes": 14200000
    },
    {
      "url": "packs/rollup-v14.zip",
      "sha256": "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945",
      "bytes": 420000
    }
  ]
}
```

Field requirements:

- `schema`: integer, MUST equal `1`.
- `packs`: array of pack objects, ordered **lowest-to-highest precedence** (later packs override earlier packs; all packs override the user's base archive). An empty array `[]` is valid and indicates no active overlays.
- `packs[i].url`: non-empty URL string (absolute `http://`/`https://` URL, including cross-origin CDN/object-storage URLs, or a relative URL resolved against the final manifest URL after redirects per RFC 3986). The resolved URL MUST use `http:` or `https:`. If `/.well-known/ac-assets.json` is served directly rather than redirected to `/manifest.json`, use root-relative paths (`/packs/...`) or absolute URLs so they do not resolve under `/.well-known/`.
- `packs[i].sha256`: 64-character hexadecimal SHA-256 digest of the exact `.zip` file bytes (case-insensitive on read, lowercase recommended on write).
- `packs[i].bytes`: non-negative integer giving the exact compressed `.zip` file size in bytes.
- Clients SHOULD ignore unknown optional properties (for forward-compatible extensions).

### 3. Pack archive layout (`.zip`)

Each pack is a standard `.zip` archive containing raw Asheron's Call DAT record payloads at canonical paths:

```text
portal/02009999.bin
highres/06009999.bin
cell/A1B2FFFF.bin
language/23000001.bin
```

Each directory maps to one retail DAT archive role:

| Pack directory | Retail DAT file                                                | DAT header `(dataset, subset)` | Typical contents                                             |
| -------------- | -------------------------------------------------------------- | ------------------------------ | ------------------------------------------------------------ |
| `portal/`      | `client_portal.dat`                                            | `(1, 0)`                       | Models, textures, icons, spells, animations, audio           |
| `highres/`     | `client_highres.dat`                                           | `(1, 1)`                       | High-resolution textures (overrides `portal/` within a pack) |
| `cell/`        | `client_cell_1.dat`                                            | `(2, *)`                       | Landblocks, terrain, buildings, dungeons (`EnvCell`)         |
| `language/`    | `client_local_<locale>.dat` (e.g., `client_local_English.dat`) | `(3, *)`                       | Localized string tables and UI text                          |

Rules:

- Every non-directory entry path MUST match `^(portal|highres|cell|language)/([0-9a-fA-F]{8})\.bin$`.
- Directory entries ending in `/` MAY be present and are ignored, provided they contain no traversal segments (`..`) or leading `/`.
- Any other path (including `..`, backslashes, absolute paths, unknown namespaces, or non-8-hex IDs) MUST be rejected as invalid.
- Duplicate identical `(namespace, fileId)` entries within the same pack MUST be rejected.
- An empty pack containing zero resource entries MUST be rejected.
- Within a single pack, if both `portal/<id>.bin` and `highres/<id>.bin` exist for the same file ID, `highres/<id>.bin` takes precedence (matching retail `client_highres.dat` over `client_portal.dat`). Across packs, later packs always override earlier packs regardless of `portal` vs. `highres`.

### 4. Client caching and safety requirements

- Clients MUST cache packs by `sha256` and MUST verify the downloaded byte count and SHA-256 digest before extracting or mounting.
- Clients MUST NOT send cookies or ambient credentials (`credentials: "omit"`).
- When `manifest.json` is fetched from a non-loopback host, clients SHOULD reject pack URLs targeting loopback or link-local addresses (`localhost`, `127.0.0.0/8`, `::1`, `169.254.0.0/16`, `fe80::/10`, `0.0.0.0`).
- Clients SHOULD enforce hard limits on manifest size (1 MiB), pack count (256), per-pack compressed size (512 MiB), total manifest compressed size (2 GiB), uncompressed pack size (1 GiB, counted from actual decompressed bytes rather than trusting ZIP headers), single-record size (64 MiB), entry count (100,000), HTTP redirect hops (5, re-validating each redirect target), and download stall timeouts.

### 5. Implementing overlays in a client

#### Asset resolution and payloads

- **Lookup precedence:** To resolve a record, walk `packs` in reverse order (from the last entry in `manifest.json` down to index `0`), then fall back to the user's base DATs.
  - For portal-domain lookups, check `highres/<id>.bin` before `portal/<id>.bin` within the same pack, then move to the next earlier pack.
  - `cell/` and `language/` are separate namespaces and do not collide with `portal/`/`highres/`.
- **Duplicate `sha256` entries:** If the same `sha256` appears more than once in `packs`, download and cache it once and apply it at its highest-precedence position.
- **Payload bytes:** Each `<id>.bin` file contains the exact raw DAT record payload (including any leading `id: u32` header that retail records carry). Clients can pass the bytes directly to their DAT record parser without additional framing.
- **No tombstones:** v1 is strictly add/replace. Removing an override from a pack reveals the lower pack or base DAT record automatically; there is no deletion marker.
- **Base archive assumptions:** v1 does not negotiate base-DAT versions; packs are authored against standard End-of-Retail (EoR) DATs.

#### Mounting strategies

Never modify the user's base DAT files in place — overlays are per-server and non-destructive.

- **Custom / alternative clients:** Mount verified packs as a read-only overlay stack ahead of the base archive reader. Clients may read directly from verified `.zip` files or transcode each pack once (keyed by `sha256`) into their own indexed binary format for O(1) lookups at runtime.
- **Retail client launchers:** Because the closed-source retail client only reads on-disk `.dat` files, a launcher can maintain a per-server DAT workspace — cloning base DATs (using copy-on-write reflinks where supported) and writing verified `.bin` payloads into the corresponding `.dat` files in manifest order (`packs[0]` through `packs[n - 1]`, with `portal/` before `highres/` within each pack). Record the workspace's ordered `sha256` list and rebuild only when it changes.

#### Sync lifecycle, error handling, and cache GC

1. **Fetch the manifest fresh:** Request `manifest.json` with `Cache-Control: no-cache` or conditional headers (`ETag` / `If-None-Match`). Packs are content-addressed by `sha256` and can be cached indefinitely.
2. **Distinguish "no overlays" from errors:**
   - In Auto (`.well-known`) mode, HTTP `404`, `403`, or `410` means the server does not publish overlays; launch normally with base assets.
   - Transport failures, `5xx` responses, malformed JSON, hash/size mismatches, or any error on an explicit custom URL should be reported to the user rather than silently ignored. Offer retry, fallback to the server's last complete cached pack set (if available), or launch with base assets only.
3. **Commit atomically:** Download each missing pack to a temporary file and verify its byte count, `sha256`, ZIP entry paths, and decompressed size limits _before_ moving it into the content-addressed cache or updating the server's active pack list.
4. **Garbage collection:** Store packs in a shared `sha256`-keyed cache and track each server's active `sha256` list separately. Once no server references a cached `sha256`, its file (and any derived index/transcoded file) can be deleted safely.

---

## Publish overlays as a server operator

Holtburger ships a standalone `ac-overlay-pack` CLI to build and verify v1 packs directly from your server's patched DAT (or HBA) directory without running any custom game-server plugin or installing Rust.

<Downloads product="ac-overlay-pack" />

To build from source instead, replace `ac-overlay-pack` below with `cargo run --release -p holtburger-tools --bin ac-overlay-pack --`.

### Create an initial delta pack

Diff your vanilla base DAT folder against your server's patched DAT folder:

```bash
ac-overlay-pack build \
  --base /path/to/vanilla-dats \
  --custom /path/to/server-dats \
  --out-pack ./dist/packs/core-v1.zip \
  --manifest ./dist/manifest.json
```

### Publish updates without re-uploading everything

Once `./dist/manifest.json` exists, choose the subcommand that matches your update strategy (no need to list prior packs manually):

- **Add a patch layer (`append`):** Keeps every pack currently in `manifest.json` and adds a small delta pack on top (also how you add your first rollup pack on top of `core-v1.zip`):

  ```bash
  ac-overlay-pack append \
    --base /path/to/vanilla-dats \
    --custom /path/to/server-dats \
    --out-pack ./dist/packs/rollup-v2.zip \
    --manifest ./dist/manifest.json
  ```

- **Replace the top rollup (`rollup`):** Keeps every pack before the last entry (e.g., `core-v1.zip`) and replaces the previous rollup (`rollup-v2.zip`) with a fresh rollup (`rollup-v3.zip`). Returning players only download `rollup-v3.zip`, fresh players download two files, and reverting a change in `rollup-v3.zip` restores `core-v1.zip` automatically:

  ```bash
  ac-overlay-pack rollup \
    --base /path/to/vanilla-dats \
    --custom /path/to/server-dats \
    --out-pack ./dist/packs/rollup-v3.zip \
    --manifest ./dist/manifest.json
  ```

- **Squash everything into one pack (`build`):** Re-running `ac-overlay-pack build` with `--manifest` ignores prior packs and rewrites `manifest.json` to a single freshly diffed pack (useful after major content drops).

### Which packs do I need to keep hosting?

**Keep every `.zip` pack currently listed in `manifest.json`** so brand-new players can download the full stack from scratch. **Any pack no longer listed in `manifest.json`** (such as a superseded `rollup-v2.zip` after running `rollup` for `rollup-v3.zip`, or old packs after squashing with `build`) is no longer needed and can be deleted once players finish active downloads — Holtburger's local cache automatically garbage-collects removed packs on next launch.

### Verify and host

```bash
ac-overlay-pack verify --manifest ./dist/manifest.json
```

Host `dist/` on any static HTTP/HTTPS server, object-storage bucket (S3, Cloudflare R2, GCS), CDN, or GitHub Release:

- **Recommended bucket setup:** Upload `manifest.json` and `packs/` together to the same bucket using relative URLs (the default), and configure `https://<your-game-host>/.well-known/ac-assets.json` to HTTP-redirect to `https://<your-bucket>/manifest.json`. Relative pack URLs resolve against the final URL after redirects, so your manifest stays portable across hosts.
- **Cross-origin pack URLs:** If `manifest.json` stays on your game host while `.zip` files live on a separate bucket or GitHub Release, pass `--pack-url https://<your-bucket>/packs/core-v1.zip` during `build`/`append`/`rollup`, and pass `--packs-dir ./dist/packs` during `append`/`rollup`/`verify` so `ac-overlay-pack` can locate local `.zip` files by `sha256`.
