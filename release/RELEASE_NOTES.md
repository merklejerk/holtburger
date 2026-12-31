## In this beta

- Cinematic camera shots transition more steadily, reducing rapid changes in focus.
- Navigation routes better around round obstacles and across connected areas, improving movement in both clients.
- Inventory actions and Live API waits now respond more reliably to the requested item change, with clearer attribution for rejected actions.
- Outdoor coordinate previews can include terrain elevation even when the area is not loaded.

## Known issues

- IPv6-only servers cannot be reached; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that the clients are unsigned; download from the official releases and follow the platform quickstart to open them.
- Some window managers limit the 3D client's requested window size; resize within supported limits.
- The 3D runtime console retains only recent messages and clears on restart; copy needed logs before they scroll away or you restart.
- Terminal movement does not simulate jumping, falling, gravity, or stairs, and prediction ignores furniture and other players; use the 3D client for movement that accounts for terrain and obstacles.

## Updating

Quit Holtburger before updating, then install the complete platform package or extract the entire archive; keep the terminal client's `content/` and `scripts/` beside its executable, and keep 3D game data outside the application folder.
