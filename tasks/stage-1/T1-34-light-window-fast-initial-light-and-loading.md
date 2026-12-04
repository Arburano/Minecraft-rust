# T1-34. Persistent light window, fast initial light, and cheaper loading

- **Status:** done (2026-12-04, cloud)
- **Depends on:** T1-33
- **Owner:** agent (cloud)

## Goal

Owner request (2026-12-04), after the answer on how light works now:

1. First make initial light fast ("item 2"). Then add persistent light grids, with an ADR ("item 1").
2. Also:
   - do not copy the 3 × 3 neighbor chunks on the main thread before meshing; give the workers shared access to the data without copies;
   - skip light computation at once for sections that are all air or all solid;
   - give more background threads on CPUs with 8+ cores;
   - cache generated chunks on disk, so coming back to a place is instant.

## Deliverables

- **Fast initial light.**
  - The open-sky shortcut: sections at or above the column's own highest block, with no emitter around, are lit without a BFS.
  - Tall boxes: one BFS per run of sections, over the 3 × 3 columns around, instead of one 3 × 3 × 3 snapshot per section (`light::column`).
  - Results are bit-identical; the equality tests are unchanged and green.
- **Persistent light window (ADR-0020).**
  - 5 × 5 columns at the full world height stay unpacked in `LightUpdates`. Edits in the inner 3 × 3 columns are a BFS on the window plus a repack of the touched sections.
  - Per-column versions in `WorldLight` keep the window in step. It warms up 3 columns per call.
  - `LightUpdates::without_window()` is the snapshot reference.
  - Test `window_edits_equal_fresh_lighting_and_the_snapshot_path`.
- **No copies for mesh jobs.** `Section` holds its blocks in an `Arc` (copy on write). Handing the 3 × 3 neighborhood to a worker clones pointers, not block data. `world-storage.md` is updated (sizes, COW).
- **All-air / all-solid sections** were already skipped (T1-09 opaque, T1-31 buried). The open-sky shortcut above adds the all-air sections that the T1-31 rule still computed.
- **Threads on 8+ cores.** The generation and mesh pools already scale with the core count, `(cores − 2) / 2` each (T1-26). The LOD workers now scale too: `(threads / 2).clamp(2, 4)`, at minimum priority.
- **Disk cache of generated columns.** The server saves every generated column in the tick it arrives (`Request::Save`, one batch per tick). Test `generated_columns_are_cached_on_disk`.
- Docs:
  - ADR-0020;
  - `lighting.md`: "Tall boxes for initial light" and "Persistent light window";
  - `world-storage.md`;
  - `performance-budgets.md`.

## Measured (cloud VM, 4 vCPU, release; VM numbers)

`light` bench `world_light`, 2 runs:

| Edit | Snapshot path, p50 / p95 | Window, p50 / p95 |
| --- | --- | --- |
| Torch | 330 / 370 µs | 108–168 / 185–223 µs |
| Stone on the surface | 375 / 691 µs | 11–18 / 29–50 µs |
| Roof over a 60-block shaft | 12.1 / 14.7 ms | 0.12–0.21 / 0.20–0.35 ms |

- **Initial light per column** (`initial_light` example, 169 columns), p50:
  - classic: 4.94 → 1.28–2.02 ms;
  - classic_plus: 2.87 → 1.28–1.77 ms.
- **Main-thread job submission** (`load_rate 16 3`, 1 run each): 302.9 → 130.6 ms over 179 updates.

## Out of scope / follow-up

- The torch case is above the 100 µs target. Most of its time is the repack of the touched sections, which could be packed lazily.
- The longest single main-thread submission (about 5 ms) was not investigated.
- Smooth light with AO and RGB light are separate tasks.
