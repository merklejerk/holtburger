## In this beta

- The 3D launcher can discover and apply custom server asset overlays, manage their cache, and offer recovery options if downloads fail.
- The Live API adds housing, character progression, title selection, and book-reading controls, plus richer inventory previews for integrations in both clients.
- Live API clients can detect contract changes through API version and schema fingerprints.
- The 3D loadout editor supports drag-and-drop assignments, slot and group recapture, and clearing individual slots.
- 3D rendering reduces floor flicker and improves shadow-state handling.

## Known issues

- IPv6-only servers are unreachable; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the platform quickstart to open a trusted download.
- Some window managers limit the 3D client’s requested window size; resize within their supported limits.
- The 3D runtime console keeps only recent messages and clears them on restart; save needed messages before they roll off or you restart.
- Terminal movement does not simulate jumping, falling, or stairs, and prediction does not account for furniture or other players; use the 3D client for terrain-aware local movement.

## Updating

Quit Holtburger before updating, then install the full package or extract the complete archive using the platform quickstart. Keep the terminal client’s `content/` and `scripts/` folders beside its executable, and select your retail game data in the 3D launcher if it is not already configured.
