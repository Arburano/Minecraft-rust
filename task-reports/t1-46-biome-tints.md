# T1-46 Biome tints for grass and leaves — report

One cloud autopilot session (session_01LdVRbixcFLMqajMLS8sDQ9C), 2026-12-07. Design: T1-38, "Design: biome tints".

## What was done

- **Biome index per column** (`world`, `worldgen`, `server`, `client`, `protocol`): `Column::{biome, biomes, set_biomes}` (16 × 16 `u8`, 256 B per column); `ProtoColumn::into_column` keeps the surface pass's biome per block column. Column record version 2 (`world::storage::RECORD_VERSION`) appends the index as a third blob; version 1 records still decode (empty index → biome 0), checked against the committed v1 golden region file. The region/metadata `FORMAT_VERSION` stays 1, so existing worlds open. `ColumnRecord::of_column`; server and client decode the index; `PROTOCOL_VERSION` 8 → 9 (golden `header.bin` regenerated).
- **Tints in the data** (`worldgen`, `mods/overworld`, `mods/overworld_plus`): `grass_tint` / `foliage_tint` per biome as `"#rrggbb"`, defaults `worldgen::DEFAULT_GRASS_TINT` / `DEFAULT_FOLIAGE_TINT` (the colors baked before), malformed values refused. Colors picked for the 3 classic and 13 `overworld_plus` biomes (our own values).
- **Blend on the client** (`client::tints`): `TintPalette` from the generator config, `blend_column` (5 × 5 average per block column, two blocks into the neighbours; missing neighbours are left out and the column is marked incomplete). `Session::tint_updates` blends new columns and re-blends incomplete neighbours when a column arrives; it only scans when the map's column count differs from the tinted count, with reused scratch lists.
- **Rendering** (`render`, `client::textures`, `client::view`): the layer table entry carries the tint kind in bits 28–29 (none, grass, foliage, grass overlay); grass and leaves from a texture source are stored gray; the grass side keeps its dirt and stores the overlay coverage in alpha (255…128). A 1,024² toroidal two-layer RGBA8 sRGB tint atlas at binding 8 (8 MiB), filled with the defaults, `TerrainRenderer::upload_tints`; `biome_tint()` in `terrain-common.wgsl`, applied in `fs_main`, `fs_translucent` and the v2 pack geometry entry. Far-LOD colors and hotbar icons apply the default tint on the CPU (`textures::default_tinted`).
- **Docs:** `worldgen.md`, `world-storage.md`, `networking-protocol.md`, `meshing-and-rendering.md` ("Biome tints").
- **Tests:** `biome_index_round_trips_and_old_records_decode`, `golden_region_file_decodes` (v1 compatibility), `random_columns_round_trip` (biomes), `generated_columns_keep_their_biome_index`, `biome_tints_are_read_and_checked`, `tints::tests` (one biome, a two-biome border fading over five blocks across the column edge, missing neighbours), `renderer_and_generator_defaults_agree`, `biome_tinted_faces_are_stored_gray_with_their_kind`, `biome_tints_color_only_marked_layers` (lavapipe), `unloaded_columns_are_reported_for_the_renderer` (every loaded column gets tints; columns with all neighbours are blended complete). All 15 golden-image tests pass unchanged on lavapipe (llvmpipe, Vulkan, `mesa-vulkan-drivers` installed in the VM); the reference scene uses no tinted layers.
- `cargo fmt --all`, `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets` clean; release tests of `world`, `worldgen`, `protocol`, `server`, `render`, `client`.

## What went wrong

- A first version of the malformed-tint test built broken TOML instead of a bad color, so it passed for the wrong reason; rewritten to replace the whole line and check that the error names `grass_tint`.
- A doc comment ended up on the wrong method after inserting `tint_updates`; moved back.
- Two clippy findings (`unnecessary_cast`, `clone_on_copy`) fixed before the final run.
- The full test run failed once in `own_textures` (`faces_come_from_the_installation_with_tints` read the raw layer table entry, which now carries the tint kind): the test now uses `layer_of` / `tint_of` and checks the stored-gray top plus its default-tinted look.

## Issues encountered

- **No benchmark numbers.** The per-frame cost of `tint_updates` (one hash lookup per loaded column, only when the column count changed) and the fragment cost (one extra texel fetch on tinted layers) were not measured; no GPU frame-time numbers from the VM.
- **Fallback textures are not tinted.** Without an installation or pack the fallback grass and leaves are already colored and stay kind "none", so biome tints show only with real (gray) textures. Follow-up: gray fallback grass/leaves.
- **Far LOD** keeps the default tint (T1-44 can read the atlas). Other dimensions use the overworld generator's palette (their biome indices are 0 today).
- **Toroidal atlas:** columns 1,024 blocks apart share texels; at a render distance above 32 chunks the far edges could show the other side's tint.
- **Laptop look check (owner):** tinted grass, grass sides and leaves at biome borders (swamp, desert, taiga in `classic_plus`), with the owner's installation; shader packs keep the tint.
