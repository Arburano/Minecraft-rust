# Datapacks

A level 1 mod: everything that can be described by data is described by data. The engine compiles datapacks into registries at load time; at runtime they cost nothing.

## Structure

```text
<mod>/data/
  blocks/*.toml      items/*.toml      entities/*.toml
  recipes/*.toml     loot/*.toml       tags/*.toml
  worldgen/biomes/*.toml   worldgen/structures/*.toml   zones/*.toml
  physics/player.toml      # movement parameters (core)
<mod>/assets/
  textures/   models/   sounds/   lang/<locale>.json   shaders/*.wgsl
```

## Block

```toml
id = "copper_pipes:copper_pipe"
model = "copper_pipes:models/pipe"
textures = { all = "copper_pipes:block/copper_pipe" }
# Per face instead of `all`: top, bottom, side, north, south, east, west; `side_overlay` is drawn over the sides.
# tint = { top = "grass" }   # multiply a gray texture by a color: grass, foliage, water
hardness = 2.5
tool = "pickaxe"
opaque = false
transparent = true                      # goes into the transparent mask
render_layer = "cutout"                 # opaque | cutout | translucent (blended after the opaque pass,
                                        # back to front: water). Default: cutout if transparent, else opaque
light_emission = 0
light_opacity = 1                       # 0..=15, attenuation of light entering the block; default 15 if opaque, else 0
collision = "model"                     # full | none | model (physics reads only this, never the mesh)
mesher = "cubic"                        # chunk mesher, ADR-0016; only "cubic" exists (the default)
states = { facing = ["north", "south", "east", "west", "up", "down"], waterlogged = [false, true] }
components = ["copper_pipes:flow"]      # behavior from WASM
tick = "none"                           # none | random | scheduled
tags = ["physics:structural"]           # namespace:path; the engine reads only physics:* (below)
drop = "copper_pipes:copper_pipe"       # what digging gives in survival (T1-58): omitted = the block
                                        # itself, "" = nothing, "ns:block" = another block's item
item = true                             # false: not an item (not in the creative catalog, never
                                        # held or dropped), e.g. water

# Rigid-body data for moving grids (ADR-0019; read only with the `moving_grids`
# capability). Every value is optional; defaults come from `collision`
# (full/model: a unit cube of mass 1; none: no mass).
[physics]
mass = 1.0                              # "kg"
inertia = [0.1667, 0.1667, 0.1667]      # multiplier of the mass per axis (uniform cube = 1/6)
volume = 1.0                            # displaced volume for buoyancy, m³
friction = 0.8
restitution = 0.0                       # 0..=1
fragile = false                         # breaks above break_energy (stage 4)
break_energy = 400.0
lift = 0.0                              # upward force × air pressure (floating blocks)
fluid = false                           # grids float in it; needs collision = "none"
```

Physics tags are presets applied before `[physics]`: `physics:light` (mass × ¼), `physics:heavy` (× 4), `physics:slippery` (friction 0.05), `physics:bouncy` (restitution 0.8), `physics:structural` (connects for assembly). An unknown `physics:*` tag is an error.

Other tags are free for mods and packs: shader packs can name blocks by them (`block_ids`, [packs.md](packs.md)). The base game tags its leaves `render:leaves`.

Every combination of `states` is a separate `BlockStateId`. Keep the number of states small: it multiplies.

## Zone (PRD §14, no. 11)

Needs the engine capability `zones`. Full format, rule resolution and the world's own zones: [zones.md](zones.md).

```toml
id = "core:frozen_peaks"
priority = 0
difficulty = 3
areas = [{ x = [-2048, 2047], z = [4096, 6143] }]
rules = { pvp = true }
spawns = [
  { entity = "core:stray", weight = 80, group = [2, 4], light = [0, 7] },
  { entity = "core:goat",  weight = 20, group = [1, 3] },
]
```

Zones by biome and zone structure or dungeon tables come later.

## Language (menu strings)

`data/lang/<code>.toml`: a flat table of `"key" = "text"`; `{0}`, `{1}`, … are arguments. The client shows the chosen language, falling back to English and then to the key. A mod adds a language by shipping its file with every key from `core`'s `lang/en.toml`; for now the last mod in load order that has the file provides the whole table. See `docs/architecture/client-menu-and-updater.md` ("Menu languages").

## Overrides

A mod may change another mod's entry only if it declared it as a dependency and set `override = true`. A conflict of two overrides of the same ID is a load error listing the mods.

## Validation

`engine-cli check` and the loader verify: the schema of each file, references to textures/models (with fallback assets), ID uniqueness, number ranges. An error shows the file and line.
