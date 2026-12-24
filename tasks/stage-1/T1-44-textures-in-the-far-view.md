# T1-44. Block textures in the far view

- **Status:** needs-owner (code done 2026-12-24; laptop look check)
- **Depends on:** T1-39
- **Owner:** agent (cloud) + laptop (look check)

## Goal

Block textures in the far pass instead of one flat color per sample, with the mip chosen by distance.

## What it does

The setting "Textures in the far view" (Advanced graphics, off by default and in every preset). Design: [`lod.md`](../../docs/architecture/lod.md).

## Owner check

Turn it on and look at the far terrain next to the loaded area: walls of grass blocks repeat the side texture's green band on every block of height; decide whether that looks right and whether it can be on by default.
