## In this beta

- Indoor routes and follow-path movement handle tight turns, doorways, drop landings, and closed doors more reliably.
- The Live API settles container-close and teleport-spell commands, reports portal refusals, and provides clearer interaction results.
- Live API walkable-surface searches can now find elevated decks connected through downward portals.
- Casting failures no longer leave characters stuck in a casting pose, and jump launches transition into falling correctly.

## Known issues

- IPv6-only servers are unreachable; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the platform quickstart to open it.
- Some window managers limit the 3D client’s requested window size; resize within the limits they allow.
- The 3D runtime console keeps only recent messages and clears them on restart; save needed messages first.
- Terminal movement is simplified: jumping, falling, and stairs are not simulated locally, and movement prediction does not account for furniture or other players. Use the 3D client for terrain-aware local movement.

## Updating

Quit Holtburger before updating and install the full package or extract the complete archive using the platform quickstart. Keep the terminal client’s `content/` and `scripts/` folders beside its executables, and select your retail game data in the 3D launcher if it is not already configured.
