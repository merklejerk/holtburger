---
title: 'Buying & trading'
description: 'Shop at vendors, exchange offers with players, or give an item directly.'
section: '3D client'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
import Media from '#lib/components/Media.svelte';
</script>

<IllustratedProse name="drudge">

## Buy or sell at a vendor

Interact with the vendor to open its shop. Drag stock into the trade queue to buy; drag carried items into the queue to sell.

Equipment in vendor stock is appraised automatically to show [cantrip-tier borders](/holtburger/3d/inventory/#recognize-cantrip-tiers). Selecting a vendor stock or queued item updates the selected-entity HUD and lets you press **E** to inspect its spells and requirements before deciding.

Check quantities and the projected currency balances. Remove unwanted entries or use **Clear** to start over. Press **Trade** when the queue and totals are right.

Wait for the result before preparing another trade. If the price, stock, range or inventory changes, review the updated feedback and adjust your queue.

</IllustratedProse>

<Media id="vendor" detail />

## Restock spell components

At vendors that sell spell components, **Fill Components** queues the difference between your carried stock (plus queued buys and sells) and your saved per-character component targets:

1. Open the **Fill Components** dropdown and choose **Configure…** to set desired stock levels. Components are grouped by type, showing your currently owned count and markers for spells that use each component.
2. Click **Fill Components** (or run `/fillcomps [category] [pyreal budget]` in chat) to stage the top-up in the vendor queue.
3. Review the queued items and total cost, then press **Trade** to buy.

Use `/fillcomps clear` to reset this character's saved component targets.

<Media id="component-targets" detail />

## Trade with another player

Select the other player and interact to open a trade. Add your items and inspect both offers before confirming.

Equipment in the other player’s offer is also appraised automatically to show cantrip-tier borders.

Use **Confirm trade** when your side is ready. Both players' acceptance is shown. **Withdraw acceptance** lets you take back your confirmation; **Reset offers** clears both offers.

If either offer changes, check the contents again before accepting. Wait for the completed transfer before leaving the window.

<Media id="player-trade" detail />

## Give a single item

For a direct handoff to a player or NPC, use [Give](/holtburger/3d/interactions/#give-an-item): select the recipient, select the item, then press **G**.
