# T1-54. Dynamic light settings page (report)

## What was done

- Design in `lighting.md`: categories, the path to the renderer, cheap and smooth, cost. No ADR: renderer only, block light unchanged.
- "Dynamic light" page (en, uk, search): quality and four category switches, saved in `dynamic_light`; Weak PC sets quality off; the pack setting `dynamic_light` follows it.
- Tests (cloud VM): `client` lib 64 and bin 20 pass, clippy `-D warnings` clean; the page checked in the Ukrainian preview.

## What went wrong

A missing import broke the first build.

## Issues encountered

- No light source exists in the game, so the category switches change nothing yet (the page says so). The renderer path is designed, not built.
- Open question 25: the mechanic category has no switch ("For now").
