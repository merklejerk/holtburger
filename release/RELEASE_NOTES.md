## In this beta

- The 3D client now supports sandboxed third-party plugins, managed from the launcher or in-game.
- Plugins can add HUD windows and overlays, commands, and chat filters; outbound HTTPS requires your approval.
- 3D pathfinding improvements make routes through indoor and outdoor terrain more reliable, including step-downs and drop portals.
- The 3D and terminal clients now show player and account identity in their window titles.

## Known issues

- IPv6-only servers cannot be reached; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; use official release downloads and follow the platform quickstart to open them.
- Some window managers limit the 3D client's requested size; resize the window within the supported limits.
- The 3D runtime console keeps only recent messages and clears on restart; copy needed logs before they scroll away or you restart.
- Terminal movement is simplified: steering can pass through obstacles and local jumping is unsupported; use the 3D client for terrain-aware movement.

## Updating

Quit Holtburger before updating, then install the complete platform package or extract the entire archive using the platform quickstart; keep the terminal client's `content/` and `scripts/` folders beside its executable, and keep your 3D game data.
