# T1-17 (part 2): rivers, tunnels, frayed biome borders, build choice

## What was done

The owner asked on 2026-11-30 to start part 2 before reviewing part 1's look. Everything below is enabled by `overworld_plus`'s data only. The `classic` engine's output is unchanged: the T1-03 determinism tests and the server golden pass.

**Generation (`worldgen`)**

- **Rivers** (`[climate.rivers]`: `scale`, `width`, `valley`, `depth`, `max_height`):
  - Where a river noise crosses zero, the land is cut into a valley down to banks above the beach line, with a channel `depth` blocks under the sea level; the sea fill turns it into water.
  - The river noise is SuperSimplex, read at a position warped by a Perlin meander. Perlin alone drew a straight river along a cell diagonal on the first map.
  - Rivers stay out of the sea and fade towards high land. The fade uses the land's smooth potential height (continentalness and erosion, without the ridge detail): fading by the detailed height made 8–9-block cliffs on mountain flanks.
  - The valley widens with the depth of the cut.
  - In foothills the cut gets shallower, leaving a dry valley. Narrowing the river there instead was tried and made canyons with 19-block steps.
  - Only a channel under the sea level reports river strength, so the `river` biome always lines water.
  - Temperature uses the height before the cut, so valleys do not turn into warmer biomes.
- **Spaghetti tunnels** (`[caves] spaghetti = { scale, radius }`): two more 3D noises on the cave grid; a tunnel where both are near zero.
  - The cave stage now interpolates x/z once per grid level and block column instead of per block. The arithmetic is the same, so classic caves are identical, and it is faster for both engines.
- **Frayed biome borders** (`[climate] blend`, 0–8):
  - Each block column chooses its biome from its climate nudged by a per-block hash.
  - It is a pure function of the position, so trees across column borders stay exact, and it costs no extra noise.
  - A first version took the biome of a jittered nearby point. It looked best, but it doubled the climate cost (surface pass 73 → 233 µs).
- **New biomes** in `overworld_plus`: `river`, `badlands` (new blocks `overworld_plus:red_sand` and `overworld_plus:terracotta`, with fallback textures in `assets`), `savanna` and `swamp`. Biome ranges accept `river = [lo, hi]`.

**Build choice (`client`, `world`)**

- `world::modset::list_builds` lists the installed builds.
- The world creation screen offers them when there is more than one, and the new world records the choice.
- Opening a world now uses the world's own build, located with `--mods-dir` and checked against the compiled capabilities, instead of refusing a world of another build (T1-27). The block textures and the session use the world's mods.
- **Docs:** `worldgen.md` (rivers, tunnels, borders, tools), `builds.md`, `performance-budgets.md`, the task file and `tasks/README.md`.

**Tests**

- `worldgen/tests/engines.rs`, new test `rivers_tunnels_and_frayed_borders`:
  - over 4.8 × 4.8 km every 24 blocks, every river channel on land is under the sea level and has the `river` biome (more than 20 samples);
  - the same columns have more air with tunnels than without;
  - with `blend = 0` the heights are equal, some border columns differ, and no differing column is farther than 12 blocks from the other biome.
- The existing continuity test (≤ 6-block steps over 12 × 12 km) passes. `steep_probe` shows ≤ 4-block steps next to rivers, block by block over 1,024 × 1,024 blocks.
- `config` unit test for the river range.
- `world::modset`: the shipped builds are listed.
- `cargo fmt --all`; clippy with `-D warnings` on the workspace and on `-p client --no-default-features`; `cargo test --workspace` on the cloud VM.

**Numbers** (`worldgen` bench `pipeline`, cloud VM 4 vCPU Xeon 2.1 GHz; VM numbers)

| | Before (1 run) | After (2 runs) |
| --- | --- | --- |
| climate, all stages | 0.46–0.54 ms (mean 0.50) | 0.46–0.48 ms (means) |
| climate, surface pass (256 block columns) | 73 µs | 102–105 µs |
| climate, packing | 0.33–0.37 ms | 0.32–0.40 ms |
| classic, all stages | — | 0.27 ms (was 0.28–0.37 ms in T1-03) |

A climate column with packing is ≈ 0.8 ms, under the 1 ms budget.

## What went wrong

- The first map showed:
  - thin, mostly dry rivers, because the fade was too gentle;
  - a straight river line, a Perlin artifact;
  - wide sand patches. Generating without rivers showed these were existing deserts, not river beaches.
- Fixes and failed attempts:
  - fading by the detailed height made cliffs (8–9 blocks);
  - narrowing faded rivers made canyons (19 blocks);
  - the jittered-point border blend doubled the surface cost;
  - the first hash-nudge amplitude dithered tens of blocks.

  Each was replaced as described above.
- The workspace run caught the committed fallback texture array: the two new blocks change it. Regenerated with `UPDATE_GOLDEN=1` and bumped `assets::CONVERTER_VERSION` to 3, so cached arrays are rebuilt.
- The first test caught river channels with a height of exactly the sea level (no water), from rounding; the strength now uses the rounded height.

## Issues encountered

- **Not reviewed on screen:** the owner has not reviewed the look of part 1 or part 2 in the game. I checked the top-down maps only: rivers meander to the sea, borders fray, and there are new biomes in the warm areas.
- **Highland rivers are dry valleys:** water exists only at the sea level. Lakes and rivers above it need a water level per column, a follow-up.
- Where the temperature changes very slowly, the frayed strip between two biomes is wider than `blend` blocks.
- `badlands` needs hot and very dry climate and was rare in the sampled maps.
- The build choice is not covered by a client test: the App code needs a window. `list_builds` and the world's recorded build are tested.
- Ores are still not mergeable (no ids), and ground cover needs block models.
