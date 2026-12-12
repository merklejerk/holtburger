## In this beta

- Indoor routes and steering better handle doorways, sharp corners, stairs, and portal hazards.
- Ground movement recovers more reliably on stair and ramp landings, and stuck detection catches slow obstruction grinding sooner.
- Door inspections and Live API queries now reflect a world door’s current open or closed state.
- Recall attempts no longer end early because of unrelated portal or server errors.
- Targeted crafting now accepts compatible materials with wildcard tools such as the Smelting Pot.

## Known issues

- IPv6-only servers are unreachable; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the platform quickstart to open it.
- Some window managers limit the 3D client’s requested window size; resize within the limits they allow.
- The 3D runtime console retains only recent messages and clears them on restart; save needed messages first.
- The terminal client does not simulate jumping, falling, gravity, or stairs, and does not predict furniture or player collisions; use the 3D client for terrain-aware local movement.

## Updating

Quit Holtburger before updating and install the full package or extract the complete archive using the platform quickstart; keep the CLI’s `content/` and `scripts/` folders beside its executables, and select your retail game data in the 3D launcher if it is not already configured.
