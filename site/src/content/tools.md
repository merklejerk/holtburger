---
title: 'Tools & development'
description: 'Inspect data with the included command-line utilities or build Holtburger from source.'
section: 'Tools'
---

<script>
import IllustratedProse from '#lib/components/IllustratedProse.svelte';
</script>

<IllustratedProse name="black-hills">

## Offline World Explorer

Explorer is built into Holtburger 3D and opens straight from the launcher’s **Explorer** tab—no server required. See the [World Explorer guide](/holtburger/3d/explorer/) for flying, spawning and posing entities, creature possession, and lighting controls.

For launching Explorer directly from a terminal, see the [Windows](/holtburger/start/3d/windows/#optional-offline-explorer), [macOS](/holtburger/start/3d/macos/#optional-offline-explorer), and [Linux](/holtburger/start/3d/linux/#optional-offline-explorer) quickstarts.

</IllustratedProse>

## Live API

Both the 3D and terminal clients include an opt-in, localhost-only HTTP/WebSocket API for external bots, companion tools, and AI agents. See [Live API & AI agents](/holtburger/live-api/) for enabling it in the launcher or CLI and using `/api prompt` to connect an agent.

## Server overlay authoring (`ac-overlay-pack`)

Server operators distributing custom DAT assets can download standalone `ac-overlay-pack` archives for Windows, macOS, and Linux from [GitHub Releases](https://github.com/merklejerk/holtburger/releases). See [Server asset overlays](/holtburger/startup/server-overlays/) for the pack format and publishing workflow.

Developer-oriented data inspection and conversion utilities (`dat-tool`, `dat2hba`, and `export-weenie-catalog`) live in the `holtburger-tools` workspace crate and can be built from source with `cargo run -p holtburger-tools --bin <tool>`. Ordinary TUI play uses the prepared data bundled with the terminal client; ordinary 3D play reads retail DATs directly.

## Development

For building the clients and working on shared crates, use the [3D development guide](https://github.com/merklejerk/holtburger/blob/main/apps/holtburger-3d/README.md#development), [terminal development guide](https://github.com/merklejerk/holtburger/blob/main/apps/holtburger-cli/README.md), and [architecture overview](https://github.com/merklejerk/holtburger/blob/main/ARCHITECTURE.md).
