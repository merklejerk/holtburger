---
title: '3D chat commands'
description: 'Messages, emotes, selection, travel, corpse permissions, and local utilities.'
section: '3D client'
presentation: reference
---

## Help and syntax

Use `/help` (alias `/?`) for the command list, and `/help COMMAND` for a topic. Commands accept **`/` or `@`**. Capitalized words below are placeholders; brackets mark optional arguments.

Unhandled commands are sent as local speech with a leading `/` converted to `@`. A leading space bypasses local commands and emotes; only that first space is removed. If `/` or `@` is then the first character, the command goes to the server regardless of the selected chat destination.

## Chat templates

Use templates in live chat or [chat macros](/holtburger/3d/action-bars/#chat-macros) to insert entity mentions:

| Template | Expands to                              |
| -------- | --------------------------------------- |
| `%s`     | Currently selected entity (or `<none>`) |
| `%c`     | Active combat target (or `<none>`)      |
| `%m`     | Your own character                      |
| `%%`     | A literal `%` character                 |

Templates expand to clickable `[Name](0xHEX)` entity tags in chat messages. Name-taking commands (`/tell`, `/invite`, `/kick`, `/permit`, `/unpermit`, `/consent remove`) automatically unwrap entity tags to the plain name.

## Tell and reply

| Command                 | Alias | Action                                                         |
| ----------------------- | ----- | -------------------------------------------------------------- |
| `/tell PLAYER, MESSAGE` | `/t`  | Tell a named player; a comma ends the name                     |
| `/tellselected MESSAGE` | `/ts` | Tell the selected player or speak directly to the selected NPC |
| `/reply MESSAGE`        | `/r`  | Reply to the most recent incoming player or NPC teller         |
| `/retell MESSAGE`       | `/rt` | Tell your most recent outgoing recipient again                 |
| `/say MESSAGE`          | —     | Send local speech for this message                             |
| `/emote MESSAGE`        | —     | Send a free-text action in local chat                          |

Example: `/tell Best Friend, meet at the lifestone`. Check the destination preview when replying; an NPC conversation can change the reply target.

## Channels

Append your message after any alias. These commands change the destination for that message, leaving the destination picker unchanged.

| Destination          | Command aliases                |
| -------------------- | ------------------------------ |
| Party                | `/f`, `/fellowship`, `/party`  |
| Allegiance           | `/a`, `/guild`, `/gu`          |
| Allegiance broadcast | `/ab`, `/allegiance broadcast` |
| Vassals              | `/v`, `/vassals`               |
| Patron               | `/p`, `/patron`                |
| Monarch              | `/m`, `/monarch`               |
| Co-vassals           | `/c`, `/co-vassals`            |
| General              | `/general`, `/cg`              |
| Trade                | `/trade`, `/ct`                |
| LFG                  | `/lfg`, `/clfg`                |
| Roleplay             | `/roleplay`, `/crp`            |
| Society              | `/society`, `/soc`             |
| Olthoi               | `/olthoi`, `/o`                |

For example, `/f ready` speaks to your party. **In h3d, `/p` means patron; in the TUI it means party.**

## Social emotes

Type `*wave*` to perform a named social emote. Typing `*` offers completions; Tab or Enter accepts a suggestion, and Enter submits the completed input.

Local speech can include gestures, such as `Hello *wave*`. Explicit tells, channel messages and `/emote` bodies keep their text literal. The [emote wheel](/holtburger/3d/chat/#use-an-emote) is another way to choose gestures.

## Party

| Command            | Alias       | Action                                                                                                  |
| ------------------ | ----------- | ------------------------------------------------------------------------------------------------------- |
| `/invite [PLAYER]` | —           | Invite a player by name or your selected player; opens **Create Party** first if you are not in a party |
| `/kick [PLAYER]`   | `/uninvite` | Dismiss a party member by name or your selected member after confirmation (leader only)                 |
| `/disband`         | —           | Disband your party for every member after confirmation (leader only)                                    |

`/invite` looks up names across nearby players, online friends, and online allegiance members. `/kick` matches any member on your current party roster, even out of visual range. Both accept inline entity mentions and `%s`.

## Select by name

Use `/scan NAME` to select a nearby creature or object by name, such as `/scan diamond golem`. Abbreviations work too. If several names match equally well, the nearest wins.

If nothing matches, chat shows **No entity found** and keeps your current selection. See [Finding creatures & objects](/holtburger/3d/nearby/) for the Nearby panel and name alerts.

## Entity tagging

| Command       | Action                                                                                           |
| ------------- | ------------------------------------------------------------------------------------------------ |
| `/tag [TEXT]` | Highlight the selected world entity with a colored 3D beacon and floating label (`!` if omitted) |
| `/untag`      | Remove the tag from the selected entity                                                          |
| `/untag all`  | Clear every active tag                                                                           |

When you are solo, tags stay local without sending chat. When you are in a party, `/tag` and `/untag` post clickable fellowship directives (`[Tag]`, `[Tag: text]`, `[Untag]`, `[Untag all]`) so other Holtburger clients highlight or clear the same targets automatically. Tags clear when the entity dies or despawns, or when you leave the party.

## Waypoint and recalls

| Command                          | Action and aliases                                                                                                            |
| -------------------------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `/waypoint [COORDINATES\|clear]` | Show, set or remove a waypoint; `/wp` is an alias                                                                             |
| `/lifestone`                     | Lifestone recall; `/lif`, `/ls`                                                                                               |
| `/marketplace`                   | Marketplace recall; `/mar`, `/mp`                                                                                             |
| `/pkarena`                       | PK arena recall; `/pka`                                                                                                       |
| `/pklarena`                      | PK Lite arena recall; `/pla`                                                                                                  |
| `/house recall`                  | House recall; `/house re`, `/hou recall`, `/hou re`, `/hor`, `/hr`                                                            |
| `/house mansion_recall`          | Allegiance housing; `/house alleg_recall`, `/house ma`, `/hou mansion_recall`, `/hou alleg_recall`, `/hou ma`, `/hom`, `/hoa` |
| `/allegiance hometown`           | Allegiance hometown; `/allegiance ho`, `/all hometown`, `/all ho`                                                             |

Example: `/waypoint 42.3N, 12.7E`. See [maps and travel](/holtburger/3d/maps-travel/) for map layers and recall controls.

## Death and permissions

| Command                                    | Action                                        |
| ------------------------------------------ | --------------------------------------------- |
| `/corpse`                                  | Show saved last outdoor death location        |
| `/corpses`                                 | List approximate deaths observed this session |
| `/permit PLAYER`, `/unpermit PLAYER`       | Grant or revoke access to your corpse         |
| `/consent on`, `/consent off`              | Accept or decline incoming permissions        |
| `/consent who`                             | List received permissions                     |
| `/consent remove PLAYER`, `/consent clear` | Discard one or all received permissions       |
| `/die`, `/rip`                             | Kill your character after confirmation        |

Death may drop items and cause vitae. For recovery and location limitations, see [corpse recovery](/holtburger/3d/maps-travel/).

## Local utilities

| Command                                                                                    | Action                                                                                                                                                                                 |
| ------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `/fillcomps [CATEGORY] [BUDGET]`                                                           | Queue spell components up to your saved targets at an open vendor, optionally limited by category or pyreal budget; see [restocking](/holtburger/3d/trading/#restock-spell-components) |
| `/fillcomps clear`                                                                         | Clear this character's saved spell component targets                                                                                                                                   |
| `/clear`                                                                                   | Clear all lines from the local chat buffer                                                                                                                                             |
| `/version`                                                                                 | Show client version and build revision                                                                                                                                                 |
| `/fps`                                                                                     | Toggle the FPS display                                                                                                                                                                 |
| `/hideui`                                                                                  | Hide or show the 2D HUD and viewport indicators (`Ctrl+Shift+H` or `Escape` restores)                                                                                                  |
| `/ui-showcase`                                                                             | Toggle conditional HUD previews without layout editing controls                                                                                                                        |
| `/assets`                                                                                  | Show the active content location                                                                                                                                                       |
| `/assets retry`                                                                            | Retry failed content loading                                                                                                                                                           |
| `/loc`                                                                                     | Print and copy character/camera location details for diagnostics                                                                                                                       |
| `/copyent`                                                                                 | Copy a JSON debugging report for the selected world or inventory entity                                                                                                                |
| `/api [status\|on [PORT]\|off\|pause\|resume\|clear\|mute [on\|off]\|prompt\|say MESSAGE]` | Toggle or inspect the localhost [Live API](/holtburger/live-api/), pause/resume automation, clear overlays, mute chimes, copy the agent prompt, or message clients                     |
| `/bot MESSAGE`                                                                             | Shorthand alias for `/api say MESSAGE` (local only; never sent to the game server)                                                                                                     |
| `/plugin [list\|reload ID\|action PLUGIN_ID ACTION_ID]`                                    | List installed [plugins](/holtburger/3d/plugins/), reload one by ID, or trigger a manifest action                                                                                      |
| `/logopolis`                                                                               | Open Logopolis                                                                                                                                                                         |

Enabled plugins can also register custom slash commands in chat autocomplete; native commands always take precedence, and colliding plugin commands are namespaced as `/<pluginId>:<command>`. Replacing the game-data files while the client is running still requires restarting with the repaired folder; `/assets retry` only retries loading.
