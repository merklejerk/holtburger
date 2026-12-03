Holtburger beta includes the 3D client and the terminal client (CLI).

## In this beta

- **Both clients:** Fixed a combat stance soft-lock that could occur when the server silently ignored a stance change.
- **Both clients:** Combat results are now credited to your active or most recent target.
- **Both clients:** Identifying an item now replaces its previously shown details with the latest ones.
- **3D client:** The minimap no longer shows outdoor coordinates while you are inside a dungeon.
- **3D client:** Dropping items into the world and selecting targets with the pointer are more reliable.
- **Terminal client:** Character selection and account ownership are restored correctly at startup, and startup failures now show the full cause.

## Known issues

- Servers that resolve only to IPv6 addresses cannot be connected to, because the game connection supports IPv4 only. Use an IPv4 address or hostname.
- Windows and macOS may warn when opening the app because it is not signed by a verified publisher. The installation guides below explain how to open it.
- Window sizing may not exactly match the requested size on some window managers, which can clamp it.
- The runtime console keeps only the most recent messages, and its history is cleared when the client restarts.

## Updating

Quit Holtburger before installing an update. Beta and nightly builds share the same installation, so installing either replaces the other. No action is required for this release.
