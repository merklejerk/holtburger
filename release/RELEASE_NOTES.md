## In this beta

- Follow-path movement turns more smoothly around corners and routes more reliably across elevated rooftops and portals.
- Live API callers can send server chat commands using slash-prefixed, @-prefixed, or bare command text.
- 3D chat history can be cleared locally with `/clear` or `@clear` without sending anything to the server.

## Known issues

- IPv6-only servers are unreachable; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the platform quickstart to open a trusted download.
- Some window managers limit the 3D client’s requested window size; resize within the limits they allow.
- The 3D runtime console retains only recent messages and clears them on restart; save needed messages before they roll off or you restart.
- Terminal movement does not simulate jumping, falling, or stairs, and prediction does not account for furniture or other players; use the 3D client for terrain-aware local movement.

## Updating

Quit Holtburger before updating, then install the full package or extract the complete archive using the platform quickstart. Keep the terminal client’s `content/` and `scripts/` folders beside its executables, and select your retail game data in the 3D launcher if it is not already configured.
