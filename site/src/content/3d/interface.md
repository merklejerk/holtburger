---
title: 'Layout & theming'
description: 'Arrange your HUD, tune readability and choose its appearance.'
section: '3D client'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
import Media from '#lib/components/Media.svelte';
import MediaCarousel from '#lib/components/MediaCarousel.svelte';
</script>

## Move and resize the HUD

Choose **Unlock UI layout** to edit the layout. Move the HUD elements and use the available resize controls, then choose **Lock UI layout** when finished. When HUD panels overlap in layout edit mode, click an exposed edge to bring that panel to the front—its stacking order is saved alongside your placements.

Give frequently used controls comfortable positions before a fight. You can arrange windows, bars, and [plugin overlays](/holtburger/3d/plugins/) separately; leave room for chat, targeting and the world view.

The [spell bar](/holtburger/3d/spells/#fit-the-bar-to-your-hud) resizes in whole columns, with a minimum of ten spells. Widen it to show more shortcuts at the current icon size. When a [Live API](/holtburger/live-api/) client publishes a persistent status panel, it appears below the minimap by default and can also be moved or resized while the layout is unlocked.

If you want to start over, use **Settings → HUD layout → Reset HUD placements**.

<Media id="hud" />

## Scale controls and text separately

Use overall UI scale to change control sizes, and text scale to adjust readability. Start with the text size you can comfortably read, then fit the controls around it.

Use **Settings → UI → HUD windows → Window background opacity** to make floating windows more solid while keeping text and icons clear, and **Overlay background opacity** to add a translucent backdrop behind frameless [Live API](/holtburger/live-api/) and [plugin](/holtburger/3d/plugins/) overlays.

<IllustratedProse name="qalabar">

## Choose fonts and themes

h3d is an Electron desktop app with a browser-based interface. Its UI uses HTML and CSS, giving themes the expressive range of web interfaces: custom typography, textures, gradients, transparency and animation.

Open **Settings → UI** to choose **Traveler’s Kit**, **Obsidian Forge**, **Berry Pop Neko**, **Base** or an installed custom theme. Body text, headings and monospace text each have a font choice; **Theme default** follows the theme’s typography.

Themes can change much more than colors: window textures and frames, buttons, tabs, fonts, HUD styling and feedback animations. A theme can give the interface a different visual character while keeping the same controls and gameplay.

</IllustratedProse>

<MediaCarousel
label="Bundled 3D client themes"
images={['theme-travelers-kit', 'theme-obsidian-forge', 'theme-berry-pop-neko']}
/>

## Install or make a theme

Choose **Open themes folder** in the theme settings. Put the theme’s folder there, click **Refresh list**, then select it. Each theme is a folder containing `theme.css`, with any accompanying images and fonts.

For your own theme, start with a few CSS overrides or build a fuller skin. Use **Reload theme** to see edits without restarting the client. HUD placement stays under your layout controls; your explicit font choices override the theme’s defaults.

The [theme authoring guide](https://github.com/merklejerk/holtburger/blob/main/apps/holtburger-3d/UI_STYLE_GUIDE.md#installing-and-using-local-themes) covers the folder structure and styling hooks.

## Keep useful information visible

Vital warnings, progression feedback and the selected-target HUD help you notice changes without opening another panel. Under **Settings → UI → Display**, **Nameplate mode** switches world labels between **Minimal** (selected, hovered and alert matches), **Smart** (focus, alerts and nearby targets in front of you) and **Always**.

Use `/fps` to toggle the FPS display when adjusting graphics. For a clean view of the world, press **Ctrl+Shift+H** or run `/hideui` to hide 2D HUD panels and viewport indicators while keeping 3D nameplates and markers visible; press **Ctrl+Shift+H** again or **Escape** to restore the HUD. For startup or rendering trouble, see [Help](/holtburger/3d/help/).

## Save the right things

Your preferences are saved on this computer. Action-bar contents, spell bindings and alert rules are saved separately for each character.
