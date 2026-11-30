# T1-27: build presentation and merged data lists

## What was done

Two ideas from the [VoxelCore review](../docs/research/voxelcore-review-2026-11-29.md). The owner approved both on 2026-11-29 and answered open question 23 with "yes".

**Part 1: build presentation.**

- **`world::modset`:**
  - `[build]` takes optional `title`, `accent` (`#rrggbb`), `menu_background` (a PNG under one of the build's mods' `data/`) and `default_world_name`.
  - They are checked when the build is read:
    - text is 1–64 characters with no control characters;
    - the color must parse;
    - the PNG must exist in a mod of the build, with no `..`.
  - The result is `ModSet::presentation()`. A set made without a build file has an empty presentation.
- **Client:**
  - the window title, the menu heading and its accent color come from the build;
  - the background is decoded once into an egui texture (at most 4096 px a side) and drawn darkened behind the menu;
  - a new world gets the build's default name.
- **Worlds:**
  - `world.toml` records `build` the first time a world is opened (`WorldInfo::claim`);
  - another build refuses the world with a message naming the right `--build`;
  - the world list shows the build.
- **Shipped builds:** `classic_plus` and `classic_agile` set a working title and an accent. `classic` keeps the engine's look.

**Part 2: merged data lists.**

- **`world::merge::merge_lists`:**
  - the provider's file declares mergeable lists in `[merge]`: `list = { key = "id", before = "<key>" }`;
  - mods that declare `extends = ["<slot>"]` in `mod.toml` add entries in load order, before the named entry or at the end;
  - a key used twice is refused with both mods named;
  - an extension may touch only the declared lists;
  - extending a provider that has no `[merge]` is an error;
  - the `[merge]` table is removed from what readers get;
  - a file without `[merge]` and without extenders is passed through byte for byte.
- **`ModSet::read_slot`** applies it, so the server, the client and the embedded server read the same merged data. `ModSet::extenders(slot)` lists the extending mods.
- **`worldgen`:** the config reader ignores `[merge]`, so the provider's file also parses when read directly (tools, benches).
- **`overworld_plus`** declares `biomes` (before the catch-all `plains`) and `tree_kinds`.
- **Server:** `server.toml` records the extenders with the slot's provider. Adding or removing one shows a notice when the world opens.
- **Docs:**
  - `docs/modding/builds.md`: the build file fields, and a new section "Extending a slot";
  - an amendment to ADR-0017;
  - open question 23 marked decided;
  - the task file and `tasks/README.md`.

**Tests:**

- `world::merge` (3 tests): order with `before` and appending; the passthrough; duplicates within the provider and between two extenders; foreign keys; missing keys; no rules; a bad `before`.
- `world::modset`: presentation parsing, normalization, and eight refused variants (bad colors, empty or multi-line title, missing or non-PNG background, `..`, unknown field).
- `worldgen/tests/engines.rs`: a test mod adds a biome and a tree kind to `overworld_plus`.
  - The biome lands just before `plains`, and there are 4 tree kinds.
  - Generated columns hash the same in two contexts.
  - The build without the mod does not have the biome.
  - A second mod reusing the biome id is refused with both names.
- `client::worlds`: a world without a build takes the first one, keeps it, and refuses another.
- `cargo fmt --all`; clippy with `-D warnings` on the workspace and on `-p client --no-default-features`; `cargo test --workspace` on the cloud VM.

## What went wrong

- The first `[merge]` made the classic tests' direct `read("worldgen/overworld.toml")` fail: the config reader denies unknown fields. The reader now ignores `merge`, because the mod loader owns it.

## Issues encountered

- **Deviations from the task text:**
  - `[merge]` holds one table per list (`key`, `before`) instead of `lists = [...]`. Biomes match in file order, and the climate file ends with a catch-all, so appended biomes would never be chosen without `before`.
  - Extending mods declare `extends` in `mod.toml`, so no file merges by accident.
  - The menu fields are flat (`accent`, `menu_background`) rather than a `menu` table.
- **Ores are not mergeable yet:** they have no ids. Adding `id` to ores is a small follow-up when a mod needs it.
- **Not checked on screen.** The menu look (title, accent, background) is untested by eye: there is no GPU screenshot of the menu. The owner checks it with `--build classic_plus` and `--build classic_agile`. No shipped build has a background image yet, because no image asset of ours exists for it.
- **A dedicated server checks the generator and slots, not the build id.** It may open a world with another build whose generator matches. Client single-player worlds check the build.
- Open question 15 (the game's name) still decides the default title; the shipped builds' titles keep "(working title)".
