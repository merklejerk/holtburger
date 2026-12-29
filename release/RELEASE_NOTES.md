## In this beta

- 3D pathfinding and movement handle stairways, doorways, rooftops, and indoor routes more reliably.
- Self-targeted spells now correctly target the caster, and skill training follows End of Retail credit rules.

## Known issues

- IPv6-only servers cannot be reached; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that clients are unsigned; download from the official releases and follow the platform quickstart to open them.
- Some window managers limit the 3D client's requested size; resize the window within supported limits.
- The 3D runtime console keeps only recent messages and clears on restart; copy needed logs before they scroll away or you restart.
- Terminal movement does not simulate jumping, falling, gravity, or stairs, and prediction ignores furniture and other players; use the 3D client for movement that accounts for terrain and obstacles.

## Updating

Quit Holtburger, then install the complete platform package or extract the entire archive using the platform quickstart; keep the terminal client's `content/` and `scripts/` beside its executable, and keep 3D game data outside the application folder.
