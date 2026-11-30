---
title: 'Crafting & salvage'
description: 'Apply tools and materials to items, or salvage unwanted equipment.'
section: '3D client'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
import Media from '#lib/components/Media.svelte';
</script>

## Crafting items

### Use an item on a target

Activate the crafting tool or ingredient, then choose the item to use it on. Follow the targeting prompt; **Escape** cancels target selection.

### Review the attempt

With **Confirm crafting attempts with success chance** enabled in gameplay settings, review the offered chance and confirm when ready. Check the target and materials before accepting an attempt that can consume or destroy them.

Read the result in chat and inspect the resulting item. For breaking items down into materials, use [salvage](#salvaging-items).

<Media id="crafting-confirmation" detail />

<IllustratedProse name="drudge">

## Salvaging items

### Choose items to salvage

Use an **Ust**, or select a carried item and choose **Salvage**. Drag individual items—or an entire carried pack or **Main Pack**—into **Items to salvage**. Dropping a pack adds its salvageable contents in slot order without duplicating items already queued; packs containing eligible items stay un-dimmed in inventory while salvaging.

You can include different materials in one batch. Each material has its own estimated output row with a salvage bag icon, showing units and workmanship, sorted by material name, workmanship, and quantity.

Items stay in your inventory while you prepare the batch. Use an item's remove button or drag it out of the queue to remove it; **Clear** empties the queue.

### Review the salvage output

Holtburger appraises missing item details as needed. If an item cannot be appraised, read its explanation and use **Retry** when ready. The batch must have a valid review before **Salvage** is available.

</IllustratedProse>

<Media id="salvage" detail />

### Salvage the selected items

Check the queued items, then press **Salvage** and review the destruction confirmation. Salvaged items are consumed. The output rows are estimates; check the resulting bags in inventory afterward.
