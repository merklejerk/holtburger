---
title: '3D settings'
description: 'Find the setting you need and know which preferences follow a character.'
section: '3D client'
presentation: reference
---

## Where to look

| Area                   | Includes                                                                                                                                                            |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Graphics               | Display mode and window size, view distance, field of view, render scale, filtering, shadows, ambient occlusion and weather                                         |
| Audio                  | Volume mix and mute preferences                                                                                                                                     |
| UI                     | Themes, font choices, UI/text scaling, nameplate mode (Minimal, Smart or Always), helper presentation and HUD placement reset                                       |
| Input                  | Keybindings, mouse movement and axis inversion                                                                                                                      |
| Gameplay               | Gameplay preferences, including automatic key attempts                                                                                                              |
| Chat controls/settings | Destinations, message/channel filters, timestamps and message suppression                                                                                           |
| Launcher App settings  | Graphics backend, display synchronization (VSync), GPU compositing, default game-data folder, and opt-in [Live API](/holtburger/live-api/) before entering the game |

Use [interface layout](/holtburger/3d/interface/) to arrange the HUD, and [graphics help](/holtburger/3d/help/#before-the-game-opens) for tuning or startup trouble.

## Choose a display mode

In **Settings → Graphics → Display**, choose fullscreen, a borderless window, or a window with a title bar. **F11** toggles fullscreen. Use **Window size** for a preset or enable **Free resize** to size the window yourself.

Confirm size and fullscreen changes when prompted to keep them. Window sizing is best effort, especially in borderless mode; the resulting dimensions may differ from the requested size.

## General and character preferences

| Saved for this local installation    | Saved per character                      |
| ------------------------------------ | ---------------------------------------- |
| HUD placement and overall appearance | Action-bar contents, loadouts and macros |
| Keybindings and mouse preferences    | Spell bindings and component targets     |
| Graphics and audio preferences       | Name-alert rules                         |
| Chat presentation and theme          | Combat controls                          |
| Spell-bar display shape              | —                                        |

Changing an interface theme is different from changing a character's bars or alert rules. Preferences are local; there is no automatic cross-computer synchronization.

## Reset and update

Use **Reset HUD placements** when you want to restore the layout. For an individual binding, use the Input settings controls rather than editing files by hand.

Keep personal scripts and game data outside the application folder when updating. Older builds may not understand preferences introduced by newer builds, so avoid relying on a downgrade to preserve every newer setting.
