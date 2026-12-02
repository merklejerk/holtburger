Holtburger beta includes the 3D client and the terminal client (CLI).

## In this beta

- **3D client:** A persistent, text-only status panel can now be driven by the live API, showing a title and basic Markdown content.
- **3D client:** A new graphics setting caps the frame rate while the window is unfocused, and the graphics settings are reorganized.
- **3D client:** Rendering stays active when the window is occluded, and the game recovers from WebGL2 context loss.
- **Both clients:** Movement is more reliable. Casting turns, door states, portal traversal, indoor moves, stair navigation and position recovery are all improved.
- **Both clients:** Navigation data now includes collision for indoor static objects, so indoor pathing and movement respect more of the environment.
- **Both clients:** The live API adds a status HUD, more portal and stair information, and expanded bot-authoring guidance.

## Known issues

- Servers that resolve only to IPv6 addresses cannot be connected to, because the game connection supports IPv4 only. Use an IPv4 address or hostname.
- Windows and macOS may warn when opening the app because it is not signed by a verified publisher. The installation guides below explain how to open it.
- Window sizing may not exactly match the requested size on some window managers, which can clamp it.
- The runtime console keeps only the most recent messages, and its history is cleared when the client restarts.

## Updating

Quit Holtburger before installing an update. Beta and nightly builds share the same installation, so installing either replaces the other. No action is required for this release.
