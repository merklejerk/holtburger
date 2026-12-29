## In this beta

- 3D navigation is more reliable around building entrances, rooftops, stairways, and multi-level indoor routes.
- Skill training costs now reflect End of Retail rules, including always-trained skills and specialization upgrades.
- Self-targeted spells correctly target the caster, and Live API inventory failures identify the affected item more reliably.

## Known issues

- IPv6-only servers cannot be reached; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; use official downloads and follow the platform quickstart to open them.
- Some window managers limit the 3D client's requested size; resize the window within supported limits.
- The 3D runtime console keeps only recent messages and clears on restart; copy needed logs before they scroll away or you restart.
- Terminal movement does not simulate jumping, falling, gravity, or stairs, and prediction ignores furniture and other players; use the 3D client for terrain- and obstacle-aware movement.

## Updating

Quit Holtburger before updating, then install the complete platform package or extract the entire archive into a fresh folder; keep the terminal client's `content/` and `scripts/` beside its executable, and keep 3D game data outside the application folder.
