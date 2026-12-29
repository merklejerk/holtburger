## In this beta

- 3D pathfinding and movement handle rooftops, stair edges, alcoves, doorways, and indoor routes more reliably.

## Known issues

- IPv6-only servers cannot be reached; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; use official downloads and follow the platform quickstart to open them.
- Some window managers limit the 3D client's requested size; resize the window within supported limits.
- The 3D runtime console retains only recent messages and clears on restart; copy needed logs before they scroll away or you restart.
- Terminal movement does not simulate jumping, falling, gravity, or stairs, and its prediction ignores furniture and other players; use the 3D client for movement that accounts for terrain and obstacles.

## Updating

Quit Holtburger before updating, then install the complete platform package or extract the entire archive using the platform quickstart; keep the terminal client's `content/` and `scripts/` beside its executable, and keep your 3D game data outside the application folder.
