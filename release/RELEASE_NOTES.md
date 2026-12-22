## In this beta

- Hide or restore the 3D HUD with the configurable shortcut (Ctrl+Shift+H by default) or `/hideui`; press Escape to restore it.
- Drop selected carried or equipped items with confirmation (Shift+G by default), and select vendor items for shared inspection.
- 3D character roster scrolling, vendor selection, and HUD layout and text scaling are improved.
- Live API v2 adds queryable 3D HUD markers, camera metadata with screenshots, and richer raycast data.
- Outdoor portal approaches and precise-coordinate parsing are more reliable, and the terminal client's burden display is corrected.

## Known issues

- IPv6-only servers are unreachable; connect using an address or hostname that resolves to IPv4.
- Windows and macOS may warn that either client is unsigned; follow the platform quickstart to open the download.
- Some window managers limit the 3D client's requested size; resize within their supported limits.
- The 3D runtime console retains only recent messages and resets when the client restarts; copy needed logs before they roll off or you restart.
- Terminal movement is simplified: steering can pass through obstacles and local jumping is unsupported; use the 3D client for terrain-aware movement.

## Updating

Quit Holtburger before updating, then install the full package or extract the complete archive using the platform quickstart; keep the terminal client's `content/` and `scripts/` folders beside its executable. Update Live API integrations for v2.0.0, including the revised screenshot and raycast contracts.
