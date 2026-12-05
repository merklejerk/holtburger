---
title: 'Character & progression'
description: 'Review your stats, spend experience, and inspect character details and defenses.'
section: '3D client'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
import Media from '#lib/components/Media.svelte';
</script>

## Review your character

Open the character sheet for attributes, vitals, skills, experience and luminance. Expand a stat for its detail and available improvement actions.

Skill sections distinguish trained and specialized skills. Check the displayed costs before spending experience; an improvement button can purchase immediately. Training a new skill has a separate confirmation.

<IllustratedProse name="lugian">

## Improve a stat or train a skill

Choose the improvement beside the stat you want to raise. Read unavailable-action explanations when you cannot buy the next improvement—for example, when you lack the required currency or have reached a cap.

To train a skill, choose **Train**, review the cost, and confirm. Check the skill's new state afterward.

</IllustratedProse>

<Media id="character-progression" detail />

## Character info and defenses

Open the **Info** tab (`Progression | Info | Spells`) for a complete character summary alongside your defenses:

- **Innate Defenses:** Innate armor, all eight damage resistances (including active [spell effects](/holtburger/3d/spells/)), and vitae penalty. Protection from worn armor is separate.
- **Endurance:** Natural resistance and natural regeneration tiers.
- **Masteries:** Active melee, ranged, and summoning masteries.
- **Luminance Augmentations & Augmentations:** Earned luminance and standard augmentation counts.
- **Character Details & Innate Attributes:** Creation date, character age, deaths, enlightenment, chess rank, fishing skill, and starting attributes.

<Media id="character-info" detail />

## Choose a title

Choose a title your character has earned from the title control.

<Media id="character-title" detail />
