## In this beta

- The 3D client adds an automated cinematic camera; toggle it with Ctrl+Shift+M (remappable in input settings) and press Esc to return to the standard camera.
- 3D pathfinding and movement handle doors, stairs, and indoor obstacles more reliably, with improved arrival placement.
- Combat stance and weapon changes stay synchronized more reliably before follow-up actions.
- Re-identifying an item clears stale mana values from its appraisal.

## Known issues

- IPv6-only servers cannot be reached; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that the clients are unsigned; download from the official releases and follow the platform quickstart to open them.
- Some window managers limit the 3D client's requested window size; resize within supported limits.
- The 3D runtime console retains only recent messages and clears on restart; copy needed logs before they scroll away or you restart.
- Terminal movement does not simulate jumping, falling, gravity, or stairs, and prediction ignores furniture and other players; use the 3D client for movement that accounts for terrain and obstacles.

## Updating

Quit Holtburger before updating. Install the complete platform package or extract the entire archive; keep the terminal client's `content/` and `scripts/` beside its executable, and keep 3D game data outside the application folder.
