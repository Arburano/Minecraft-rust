# T1-27. Build presentation and merged data lists

- **Status:** done (2026-11-29; open question 23 decided: yes)
- **Depends on:** T1-24, T1-17 part 1; part 2 waits for [open question 23](../../docs/open-questions.md)
- **Owner:** agent (cloud)

## Goal

Two ideas from the [VoxelCore review](../../docs/research/voxelcore-review-2026-11-29.md) that fit our builds (ADR-0017):

1. A build presents a game, not only a list of mods: the industrial and RPG builds should look like different games in the menu.
2. Several mods can add entries to one generator's lists (biomes, ores, trees, structures) without one mod owning the whole file.

## Deliverables

**Part 1: build presentation.**

- `[build]` gains optional fields:
  - `title`: the window title and the name in the menu;
  - `menu`: a background image and an accent color from the build's mods;
  - `default_world_name`.

  Validated like the rest of the build file; defaults keep today's look.
- The client shows them; a world records its build, as it records its generator now.
- Open question 15 (the game's name) still decides the default title.

**Part 2: merged data lists** (after the owner's answer to open question 23).

- A data file may declare lists that other mods extend: `[merge] lists = ["biomes", "ores"]` in the providing mod's file.
- Other mods put `data/<same path>` with only those lists. The engine appends their entries in load order and refuses duplicates by id, naming both mods.
- Only the listed keys merge; everything else keeps the slot's single owner (ADR-0017 rule: one responsibility per module).
- The worldgen config (`climate` engine) is the first user: biomes and tree kinds from another mod.

## Acceptance criteria

- [x] Part 1: two builds show different titles and menu looks (`classic_plus` and `classic_agile` set a title and an accent; the owner checks the look); a world reopens with its build; tests for parsing and defaults.
- [x] Part 2: a test mod adds a biome to `overworld_plus` without copying its file; a duplicate id is a clear error; generation stays deterministic (T1-03 tests).

Report: [t1-27](../../task-reports/t1-27-build-presentation-and-merged-data.md).

## Out of scope

Per-build permissions for mod code (the stage 3 mod API and ADR-0006 manifests decide them).
