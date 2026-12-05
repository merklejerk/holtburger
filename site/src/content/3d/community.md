---
title: 'Community'
description: 'Group up, keep in touch and manage your social connections.'
section: '3D client'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
import Media from '#lib/components/Media.svelte';
</script>

<IllustratedProse name="danbys-outpost">

## Form a party

Open **Social → Party** and choose **Create Party** to set up a party first, or invite a player directly while solo. Choosing **Invite to party** in the selected-target actions—or running `/invite [player]` in chat—opens **Create Party** automatically when you are not in a party and dispatches the invitation as soon as the party is created.

Once in a party, review its name, XP/luminance arrangement, recruitment settings and roster in **Social → Party**. Leaders can manage recruitment, let members invite, dismiss members (`/kick [player]` or `/uninvite [player]`), transfer leadership, or disband the party (`/disband`). Members can leave at any time.

The party HUD keeps teammates’ health, stamina and mana visible while you play. Click a member to select them for a targeted action or spell.

</IllustratedProse>

<div class="media-group">
<Media id="party-hud" detail />

<Media id="party" />
</div>

## Tag targets for yourself or your party

Highlight a world creature or object with a colored 3D beacon and floating label above its nameplate—useful for calling focus targets, marking levers, or keeping track of an objective in a crowded room.

- Select a world entity and choose **Tag** in the [selected-entity HUD](/holtburger/3d/interactions/#use-the-selected-entity-hud), or run `/tag [text]` in chat. Without custom text, the tag shows **`!`**.
- Remove a single tag with **Untag** or `/untag`, or clear every active tag with `/untag all`.
- When you are solo, tags stay local without sending chat. When you are in a party, tags broadcast through fellowship chat with clickable entity links so other Holtburger clients highlight and clear the same targets automatically.

Tags clear automatically when the target dies or despawns, or when you leave the party. See [entity tagging commands](/holtburger/3d/chat-commands/#entity-tagging) for full syntax.

<Media id="entity-tag" detail />

## Friends

In **Friends**, enter a character name and choose **Add Friend**. Search and the online filter help you find someone when the list is long. Use the Tell action beside a friend to start a message; the remove action takes them off your list.

## Allegiance

Use **Allegiance** to inspect your patron, vassals and membership information. Relationship actions let you break from a patron or dismiss a vassal after confirmation; review the named character before confirming. Recall destinations connected to your allegiance appear with the other [travel options](/holtburger/3d/maps-travel/).

<Media id="allegiance" detail />

## Control interruptions

In **Ignores**, enter a name and choose **Ignore character** or **Ignore account**. Account ignores also cover the target’s other characters. Search the list to remove an ignore later. Under party invitation preferences, **Ignore party invitations** lets you decline invitations while you are busy.

Use [chat filters](/holtburger/3d/chat/#filter-the-noise) when you want to reduce message categories rather than ignore a person.

## Corpse permissions

Grant a player access to your corpse:

```text
/permit Best Friend
```

Revoke that grant with `/unpermit Best Friend`.

To manage permissions other people grant you:

| Command                        | Action                            |
| ------------------------------ | --------------------------------- |
| `/consent on` / `/consent off` | Accept or decline incoming grants |
| `/consent who`                 | List received permissions         |
| `/consent remove PLAYER`       | Discard one received permission   |
| `/consent clear`               | Discard all received permissions  |
