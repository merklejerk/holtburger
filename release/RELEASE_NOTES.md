## In this beta

- Indoor and outdoor pathfinding improves obstacle-aware steering and reports why movement gets stuck.
- Combat movement and targeted jumps benefit from more capable steering and safer jump planning.
- The Live API adds route and jump previews, read-only action and spell bar visibility, and more reliable event handling.

## Known issues

- IPv6-only servers are unreachable; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the platform quickstart to open it.
- Some window managers limit the 3D client's requested window size; resize within the limits they allow.
- The 3D runtime console keeps only recent messages and clears them on restart; save needed messages first.
- The terminal client does not simulate jumping, falling, gravity, or stairs; the server may correct movement or reject actions.

## Updating

Quit Holtburger before updating and follow the platform quickstart; fully extract portable archives, keep 3D game data outside the application folder, and keep the terminal client's `content/` and `scripts/` folders beside its executables.
