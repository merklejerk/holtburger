Holtburger beta includes the 3D client and the terminal client (CLI).

## In this beta

- **3D client:** Added an optional winter look with snowy terrain and scenery plus falling snow, enabled from the graphics settings.
- **3D client:** The sky now dips at the horizon and blends smoothly into the distance.
- **3D client:** Resisting a spell now shows a shell effect that fits your character.
- **Terminal client:** Added a `/loc` command that prints your current cell, position and orientation in chat.
- **Terminal client:** `/tell` accepts multi-word player names using a comma, for example `/tell Some Player, hello`.
- **Both clients:** Outdoor navigation and collision are more accurate, and characters no longer get stuck in nearby geometry as easily.

## Known issues

- Servers that resolve only to IPv6 addresses cannot be connected to, because the game connection supports IPv4 only. Use an IPv4 address or hostname.
- Windows and macOS may warn when opening the app because it is not signed by a verified publisher. The installation guides below explain how to open it.
- Window sizing may not exactly match the requested size on some window managers, which can clamp it.
- The runtime console keeps only the most recent messages, and its history is cleared when the client restarts.

## Updating

Quit Holtburger before installing an update. Beta and nightly builds share the same installation, so installing either replaces the other. Terminal client users should let the client download its updated navigation content when prompted; no other action is required for this release.
