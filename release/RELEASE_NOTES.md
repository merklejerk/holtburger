## In this beta

- 3D path following no longer stalls during turns, and routes through cave entrances, around exposed ramp edges, and onto raised platforms are more reliable.
- Icon-only HUD buttons are centered more consistently, including the HUD power control.

## Known issues

- IPv6-only servers cannot be reached; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; use downloads from the official releases and follow the platform quickstart to open them.
- Some window managers limit the 3D client's requested size; resize the window within the supported limits.
- The 3D runtime console keeps only recent messages and clears on restart; copy needed logs before they scroll away or you restart.
- Terminal movement is simplified: steering may pass through obstacles, and local jumping is unsupported; use the 3D client for terrain-aware movement.

## Updating

Quit Holtburger before updating, then install the complete platform package or extract the entire archive using the platform quickstart; keep the terminal client's `content/` and `scripts/` folders beside its executable, and retain your game data for the 3D client.
