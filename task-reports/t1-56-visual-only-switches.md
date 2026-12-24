# T1-56. Look-only switches (report)

## What was done

- The audit and table in `meshing-and-rendering.md`.
- New switches "Biome colors" and "Smooth zoom" (en, uk, search); Weak PC turns both off. Biome colors off uses the default tint and uploads the column tints again.
- Tests (cloud VM): `client` lib 65 and bin 20 pass, clippy `-D warnings` clean.

## What went wrong

None.

## Issues encountered

- Weak PC still keeps distance fog (the preset's choice since T1-48): without fog the world ends in a hard edge. The owner may want it off.
- Features named in ADR-0021 that do not exist yet (clouds, weather, animated textures, view bobbing, particles) have nothing to switch.
- The switching of biome colors has no test of its own and was not tried in a running game.
