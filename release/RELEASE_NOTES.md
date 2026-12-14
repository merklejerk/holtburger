## In this beta

- Outdoor 3D scenes can render soft shadows from static world geometry, with expanded controls in Explorer.
- Indoor and outdoor routes better handle tight turns and avoid solid scenery, closed doors, and non-target portals; previews can plan arrival near solid objects.
- The Live API adds clearance-checked walkable-surface discovery and jump-reachability checks, and jump previews can test hypothetical takeoff points.
- Settled Live API interactions now distinguish vendors, containers, doors, and ordinary NPCs, avoiding false container-open failures for NPCs.
- The terminal dashboard now classifies corpses separately.

## Known issues

- IPv6-only servers are unreachable; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the platform quickstart to open it.
- Some window managers limit the 3D client’s requested window size; resize within the limits they allow.
- The 3D runtime console keeps only recent messages and clears them on restart; save needed messages first.
- The terminal client does not simulate jumping, falling, gravity, or stairs, and does not predict furniture or player collisions; use the 3D client for terrain-aware local movement.

## Updating

Quit Holtburger before updating and install the full package or extract the complete archive using the platform quickstart; keep the CLI’s `content/` and `scripts/` folders beside its executables, and select your retail game data in the 3D launcher if it is not already configured.
