---
title: 'Equipment loadouts'
description: 'Save equipment swaps that change only the slots you choose.'
section: '3D client'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
import Media from '#lib/components/Media.svelte';
</script>

## Capture your current gear

1. Equip the items you want in the loadout.
2. In **Inventory**, choose **Create loadout**—or right-click an empty [action-bar cell](/holtburger/3d/action-bars/) and choose **Create loadout…**.
3. Check the slots or slot groups this loadout should change (group toggles switch an entire group on or off at once).
4. Optionally choose a name and an emoji badge with custom colors.
5. Save directly to the chosen cell, or drag the result icon onto an action-bar cell.

## Choose what changes

| Slot in the builder   | Result when activated |
| --------------------- | --------------------- |
| Checked, with an item | Equip that item       |
| Checked, empty        | Unequip that slot     |
| Unchecked             | Leave that slot alone |

For example, include only your weapon slots to swap weapons while leaving your armor and jewelry untouched. Include an empty slot when the gear change should explicitly clear it.

<Media id="loadouts" detail />

<IllustratedProse name="lugian">

## Activate and edit

Activate the saved [action-bar cell](/holtburger/3d/action-bars/) to apply the loadout. If an item is missing or a change fails, read the feedback and check your equipment. Other changes may already have succeeded.

To update a saved loadout later, right-click its action-bar cell and choose **Edit loadout…**. The editor highlights any missing items, lets you adjust included slots, name, or badge in place, and offers **Recapture equipped** to refresh the loadout from what you are currently wearing.

Loadouts are saved with that character's action bars.

</IllustratedProse>
