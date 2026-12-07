# T1-46. Biome tints for grass and leaves

- **Status:** needs-owner (code done 2026-12-07, cloud autopilot; laptop look check under "Exit checks")
- **Depends on:** — (follow-up of T1-38)
- **Owner:** agent (cloud autopilot) + laptop look check

## Goal

Grass and leaves take the color of the biome they grow in, with smooth borders, without breaking greedy merging. Design: [T1-38, "Design: biome tints"](T1-38-gameplay-polish-part-1.md#design-biome-tints-for-t1-46).

## Plan

1. **Biome index in the column, the store and the stream.** `Column` keeps a 16 × 16 `u8` biome index (`biome(x, z)`, `biomes()`, `set_biomes`); the generator fills it from the surface pass; column record version 2 appends it as a blob (version 1 records still decode, biomes 0); `PROTOCOL_VERSION` 8 → 9.
2. **Tints in the data.** `grass_tint` / `foliage_tint` per biome in the worldgen data (sRGB hex); a biome without them takes today's fixed colors (`textures.rs::tint_color`). The client gets the dimension's biome tint list from the same mod data.
3. **Untinted texture layers + a tint kind per layer.** The texture array stores tinted textures gray; a per-layer `tint: none | grass | foliage` flag reaches the shader.
4. **Tint atlas.** A 2D RGBA8 atlas around the camera (one texel per block column, grass and foliage), each texel the 5 × 5 average (smooth borders), filled on the client when a column and its neighbours are present, uploaded like the light atlas.
5. **Shader.** The terrain fragment shader multiplies tinted layers by the atlas texel; validation test; golden images.
6. **Docs + laptop look check** (`needs-owner`).

## Deliverables

- Part 1 (done): `world::Column::{biome, biomes, set_biomes}`, `world::storage::{RECORD_VERSION = 2, OLDEST_RECORD_VERSION = 1}`, `ColumnRecord::{biomes, of_column}`; `ProtoColumn::into_column` keeps the biome index; server and client decode it; `PROTOCOL_VERSION = 9` (golden `header.bin` regenerated). The committed v1 region golden file still decodes (biomes empty).
- Part 2 (done): `Biome::{grass_tint, foliage_tint}` parsed from `"#rrggbb"` (`worldgen::{DEFAULT_GRASS_TINT, DEFAULT_FOLIAGE_TINT}` when absent, malformed refused); colors for the 3 `overworld` and 13 `overworld_plus` biomes (own picks); `worldgen.md` updated. Test `biome_tints_are_read_and_checked`.
- Part 3a (done): `client::tints` — `TintPalette` (from the generator config, defaults for unknown indices) and `blend_column` (5 × 5 average per block column, two blocks into the neighbours, missing neighbours left out and the column marked incomplete). Tests: one biome, a two-biome border (fade over five blocks across the column edge), missing neighbours.
- Part 3b (done): the layer table entry carries the tint kind in bits 28–29 (`textures::{TINT_SHIFT, TINT_GRASS, TINT_FOLIAGE, TINT_GRASS_OVERLAY, layer_of, tint_of}`); grass and leaves from a texture source are stored gray; the grass side keeps its dirt and stores the overlay coverage in alpha (255 none … 128 full); fallback textures stay as they are (kind none). Renderer: a 1,024² toroidal 2-layer RGBA8 sRGB tint atlas at binding 8 (`TINT_ATLAS`, filled with `DEFAULT_GRASS_TINT` / `DEFAULT_FOLIAGE_TINT`), `TerrainRenderer::upload_tints(cx, cz, grass, foliage)`, `biome_tint()` in `terrain-common.wgsl` applied in `fs_main`, `fs_translucent` and the v2 `fs_pack`; far-LOD colors and hotbar icons apply the default tint on the CPU (`textures::default_tinted`). Tests: `biome_tinted_faces_are_stored_gray_with_their_kind`, `renderer_and_generator_defaults_agree`, `biome_tints_color_only_marked_layers` (lavapipe); all 15 golden-image tests unchanged on lavapipe.
- Part 4 (done): `Session::tint_updates` (new columns blended, incomplete neighbours re-blended when a column arrives, unloaded columns forgotten) called by the view, which uploads with `upload_tints`; session test `unloaded_columns_are_reported_for_the_renderer` checks every loaded column gets tints and fully surrounded ones are complete. Docs: `worldgen.md`, `world-storage.md`, `networking-protocol.md`, `meshing-and-rendering.md`.
- Report: [task-reports/t1-46-biome-tints.md](../../task-reports/t1-46-biome-tints.md).

## Exit checks

- Tests: `biome_index_round_trips_and_old_records_decode`, `golden_region_file_decodes` (v1 compatibility), `random_columns_round_trip` (biomes), `generated_columns_keep_their_biome_index`, protocol round trips with a biome index.
- Blend on a two-biome border (unit test), shader validation, golden images.
- Laptop: the look of tinted grass and leaves at biome borders.
