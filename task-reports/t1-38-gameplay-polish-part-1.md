# T1-38: Gameplay polish, part 1

## What was done

Two autopilot sessions. The first surveyed what exists and added block hardness to the registry (`Registry::hardness`, `crates/world`). This session took over the stale lock and did the rest of the cloud part:

- **Hold to dig** — `crates/client/src/digging.rs`: a window-free `Digging` state. Break time is `1.5 s × hardness` by hand (open question 24, `// OPEN-QUESTION: 24`). A block without hardness breaks at once; while the button stays held, the next one waits 0.25 s. Changing the target or releasing the button starts over. Long frames never skip a break. `Session::dig_tick(dt, held)` and `Session::crack()` wire it to the world. `app.rs` tracks the left button's press and release and digs per frame, not per tick. Focus loss and pause already reset `Keys`, so a missed release cannot leave digging stuck.
- **Outline** — `crates/render/src/outline/`: a 24-vertex line list built from the vertex index, with no vertex buffers, so it works on paths B, Bi and C. It is inflated by 0.002 blocks, depth tested and not depth written. `view.rs` draws it after the entity boxes.
- **Cracks** — the same renderer draws a 36-vertex face overlay. Its pattern is procedural: Voronoi borders on a 16-texel grid that grow from the face centers over 10 stages. It uses no texture and no third-party art.
- **Biome tints** — designed in the task file and split into follow-up T1-46. It needs a column format and protocol change and a 2D tint atlas in the shader.
- **Docs**: `docs/open-questions.md` (no. 24), `docs/architecture/client-menu-and-updater.md` (controls), task file, `tasks/README.md`.

Tests (cloud VM, 4 vCPU, release, 1 run):
- `client` digging unit tests: 8 passed;
- `client --test session`: 6 passed. This includes the new `holding_the_dig_button_breaks_the_block_after_its_break_time`, which digs the ground with simulated 1/60 s frames and checks the break time within 2 frames and cracks reaching stage 9;
- `render` outline tests: 3 passed, including the WGSL validation through naga.

`cargo fmt --all` and `RUSTFLAGS="-D warnings" cargo clippy -p client -p render --all-targets` are clean. There are no benchmark numbers: the change adds one raycast per frame (already done for the target), and nothing in the hot loop allocates.

## What went wrong

- `use world::BlockPos` does not exist; the type is at `world::coords::BlockPos`. A workspace clippy run caught it, and it was fixed.
- A shell command held a stray `cat >> /dev/null`, which waited on stdin. It was stopped, and the open-question row was then added in a separate step.
- `git pull --rebase` after merging `origin/main` dropped the merge commit. Main had no content that `autopilot` lacked (checked with `git merge-tree`), so nothing was lost.

## Issues encountered

- **Laptop look check (owner):**
  - the outline is 1 px (wgpu has no line width), so check whether it reads well at 1080p and above;
  - check that the cracks do not z-fight;
  - check that hold-to-dig timing feels right.
- Shader-pack render graphs (`View::render_graph`) draw neither the outline nor the cracks, just as they do not draw entity boxes. They need a hook in the graph's overlay stage later.
- The outline is always a full block, even for torches. Per-shape boxes wait for block shapes beyond `Collision`.
- The break-time formula and tools are open question 24.
- Biome tints → T1-46 (design in the task file).
