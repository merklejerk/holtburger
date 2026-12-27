---
title: 'Plugins'
description: 'Install, approve, arrange, and manage plugins in Holtburger 3D.'
section: '3D client'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
</script>

Holtburger 3D supports sandboxed plugins that add themed floating windows, click-through HUD overlays, custom slash commands, and chat filters. Existing Decal plugins and profiles cannot be imported.

## Install and enable plugins

Open **Plugins** from the launcher footer before connecting, or from the bottom-right toolbar while in the world.

1. Click **Install plugin** and pick a `.zip` or `.hbplugin` bundle.
2. Check the box on the left of a plugin row to enable or disable it.
   - Toggles in the **Launcher** set the global default.
   - Toggles **in-game** override enablement for the current server only.
3. If a plugin requests outbound internet access, review its domain list and click **Review & Approve…** before enabling it.
4. Installing a newer archive with the same plugin ID upgrades it in place while preserving your enablement, storage, and HUD placements.

Plugins run strictly while your character is logged into the world—they stay alive across portalspace teleports and stop cleanly at character select.

## Open plugin windows and actions

- **Primary quick button:** Plugins that declare a primary window or action display one icon button on their collapsed row in the Plugins Manager.
- **Command Palette (`Ctrl+K`):** Jump to any built-in panel, plugin window, or plugin action by typing a few letters (rebindable under **Settings → Input**).
- **Chat commands:** Use `/plugin list`, `/plugin reload <id>`, or `/plugin action <pluginId> <actionId>`, plus any slash commands registered by enabled plugins.

<IllustratedProse name="qalabar">

## Arrange overlays and read diagnostics

Plugin windows and frameless overlays appear in [HUD layout mode](/holtburger/3d/interface/#move-and-resize-the-hud) alongside your built-in bars:

- Drag and resize each window or overlay independently; click an exposed edge of an overlapped panel in layout edit mode to bring it to the front.
- Adjust **Settings → UI → HUD windows → Overlay background opacity** to give frameless plugin and Live API overlays a readable translucent backdrop.
- Expand any plugin row in the Plugins Manager to inspect its description, click **Reload** or **Remove**, or open **Diagnostics** (recent logs, storage usage, UI commit size, and chat-filter latency).
- Uninstalling a plugin lets you delete its saved storage and automatically clears its saved HUD placements.

</IllustratedProse>

## Safety and permissions

- Every plugin runs inside an OS-sandboxed Chromium worker with no access to your filesystem, Node, or raw sockets.
- Plugins never need the localhost [Live API](/holtburger/live-api/) HTTP server (`/api`) to be turned on.
- Outbound HTTPS is opt-in and explicitly approved per plugin—if an update adds a new domain, the plugin pauses until you review and approve it. Localhost and private LAN addresses are always blocked.

Building your own plugin? See the [3D plugin development guide](/holtburger/plugins/) and the complete [3D plugin API reference](/holtburger/plugins/reference/).
