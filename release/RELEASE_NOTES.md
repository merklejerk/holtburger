## In this beta

- Navigation handles overlapping interior spaces and routes more reliably, reducing stalls in both clients.
- The 3D minimap adds an animated reticle for the selected entity, and the combat HUD reflects the active attack profile.
- Live API 3.2 reports movement policy, navigation stall details, inventory slot usage, and adjusted raycast origins.
- Carried items no longer disappear from inventory when a server rejects a drop.

## Known issues

- IPv6-only servers cannot be reached; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that the clients are unsigned; download from the official releases and follow the platform quickstart to open them.
- Some window managers limit the 3D client's requested window size; resize within supported limits.
- The 3D runtime console keeps only recent messages and clears on restart; copy needed logs before they scroll away or you restart.
- Terminal movement does not simulate jumping, falling, gravity, or stairs, and prediction ignores furniture and other players; use the 3D client for movement that accounts for terrain and obstacles.

## Updating

Quit Holtburger before updating, then install the complete platform package or extract the entire archive; keep the terminal client's `content/` and `scripts/` beside its executable, and keep 3D game data outside the application folder.
