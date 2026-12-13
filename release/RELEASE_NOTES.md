## In this beta

- Indoor and outdoor route previews better avoid solid objects and NPCs, with arrival-radius options for reaching nearby targets.
- The 3D client now halts before newly detected closed doors instead of grinding into them.
- Live API previews can discover walkable ledges and assess jump reachability, including from hypothetical takeoff points.

## Known issues

- IPv6-only servers are unreachable; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the platform quickstart to open it.
- Some window managers limit the 3D client’s requested window size; resize within the allowed limits.
- The 3D runtime console keeps only recent messages and clears them on restart; save needed messages first.
- The terminal client does not simulate jumping, falling, gravity, or stairs, and does not predict furniture or player collisions; use the 3D client for terrain-aware movement.

## Updating

Quit Holtburger before updating and install the full package or extract the complete archive; keep the CLI’s `content/` and `scripts/` folders beside its executables, and ensure the 3D launcher has your retail game data selected.
