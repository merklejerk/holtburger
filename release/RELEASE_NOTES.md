## In this beta

- Fixed title music loading in the 3D client.

## Known issues

- IPv6-only servers are unreachable; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the platform quickstart to open it.
- Some window managers limit the 3D client's requested window size; resize within the limits they allow.
- The 3D runtime console keeps only recent messages and clears them on restart; save any messages you need first.
- Terminal-client movement is simplified: jumping is unsupported, steering can pass through obstacles, and predictions ignore furniture and other players; the server may correct your position or reject actions.

## Updating

Quit Holtburger before updating and follow the platform quickstart; fully extract portable archives, keep 3D game data outside the application folder, and keep the terminal client's `content/` and `scripts/` folders beside its executables.
