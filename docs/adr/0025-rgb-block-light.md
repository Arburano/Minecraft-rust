# 0025. RGB block light

Status: Proposed (T1-45, 2026-12-24)

## Context

Block light is one 4-bit level, so every torch, lamp and glow has the same color. Colored sources would need one level per color.

- Stored light per section: two nibble channels (block, sky), 2,048 bytes each, or 1 byte when uniform (ADR-0011, `lighting.md`).
- GPU: 16³ bricks in an `R8Uint` atlas, one byte per cell (`block | sky << 4`), 8,192 bricks = 32 MiB; uniform sections take none.
- The mesh holds no light: the fragment shader reads the atlas (T1-36). The quad format is not involved.
- Measured costs of the one channel (VM): incremental add ≤ 3.4 µs p95, removal ≤ 16.8 µs p95 per torch in the snapshot (T0-08); a torch edit through the persistent window 71–83 µs p95 (T1-35).

## Decision (proposed)

Three block channels R, G, B (4 bits each) plus sky.

- **Data:** `LightProps::emission` becomes `[u8; 3]`, `0..=15` each. A block that declares one number emits that level on all three, so existing mods look as before. Declaring colors is a data change of the block definition.
- **BFS:** the same algorithm, run for each channel on its own (`L = max(src, neighbors − 1 − opacity)` per channel). A channel with no source in reach is skipped. Opacity stays one number: no colored glass in this step.
- **CPU storage:** four nibble channels, each uniform (1 byte) or 2,048 bytes. A section lit only by white sources may share one array for R, G and B.
- **GPU:** the atlas becomes `R16Uint` (`r | g << 4 | b << 8 | sky << 12`). The indirection entry of a uniform section holds the same 16 bits.
- **Shader:** smooth light (9 cell reads per fragment) stays; each read unpacks four values and averages three block colors.
- **Mesh and quad format:** unchanged.

## Consequences

Sizes follow from the formats; times are **estimates**, not measurements.

| | Now | With RGB |
| --- | --- | --- |
| Stored light, worst section | 4 KiB | 8 KiB |
| Stored light, section with no block light | 1 byte + sky | 3 bytes + sky |
| GPU atlas | 32 MiB | 64 MiB |
| BFS work per colored or white torch edit | 1× | up to 3× (white: the same three times, or 1× with the shared-array shortcut) |
| Sky light work | 1× | 1× |

- A torch edit at 71–83 µs p95 would exceed the 100 µs budget at 3×. So implementation must either share the work for equal channels or relax three 4-bit values packed in one `u16` in a single queue. The second needs a reference implementation and a benchmark (rule 3).
- The column record's light blob gets a new version; old blobs are relit.
- Weak GPUs: 32 MiB more memory and more arithmetic per fragment. "Colored light" needs a switch (ADR-0021 decision 6), with the `R8` path kept for off, which means two shader variants.
- Shader packs that read light need a new input; the old one can stay as the maximum of the three.

## Alternatives considered

- **Color index per cell (hue + one level):** one extra byte, but two colors cannot mix in a cell.
- **Color only from dynamic lights (T1-54):** cheap, but placed lamps stay white.
- **5-6-5 in 16 bits with 4-bit sky elsewhere:** more levels than the BFS produces; no gain.

## Questions for the owner

1. Is colored light wanted before stage 3 (mods)?
2. If yes: full mixing (this proposal) or the hue index?
