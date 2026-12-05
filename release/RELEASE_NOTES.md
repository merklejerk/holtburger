## In this beta

- **3D client:** Holding Smart Tab now selects the nearest traversable target when no target meets its immediate targeting rules.
- **3D client:** Spell formulas show a compact component-icon preview, with the full component list available on expansion.

## Known issues

- IPv6-only servers cannot be reached; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the relevant platform quickstart to open it.
- Some window managers may clamp the requested 3D window size; resize the window within the limits they allow.
- The 3D runtime console keeps only recent messages and clears its history on restart; save any needed messages before restarting.
- The terminal client does not simulate jumping, falling, gravity, or stairs, and its movement prediction does not account for furniture or other players; the server may correct your position or reject actions.

## Updating

Quit Holtburger before updating and follow the platform quickstart; extract portable archives in full, keep 3D game data outside the application folder, and keep the terminal client's `content/` and `scripts/` folders beside its executables.
