Holtburger beta includes the 3D client and the terminal client (CLI).

## In this beta

- **3D client:** Terrain no longer shows depth cracks when viewed at grazing angles.
- **3D client:** Objects that use a simple single-mesh setup now display correctly, and a server-specific missing asset no longer disrupts the rest of the scene.
- **3D client:** Vendor windows show currency with a name when its icon is unavailable, and offer tooltips and rows are shorter.
- **3D client:** Chat scrollbar hover and the minimap compass "N" marker are steadier.
- **Both clients:** The Live API now has a published reference, and the player guides have been refreshed.

## Known issues

- Servers that resolve only to IPv6 addresses cannot be connected to, because the game connection supports IPv4 only. Use an IPv4 address or hostname.
- Windows and macOS may warn when opening the app because it is not signed by a verified publisher. The installation guides below explain how to open it.
- Window sizing may not exactly match the requested size on some window managers, which can clamp it.
- The runtime console keeps only the most recent messages, and its history is cleared when the client restarts.

## Updating

Quit Holtburger before installing an update. Beta and nightly builds share the same installation, so installing either replaces the other. No action is required for this release.
