# T4-04. Grid assembly, disassembly, splitting and the grids mod API

- **Status:** engine part done ([report](../../task-reports/t4-04-grid-assembly.md)); the WIT part waits for the stage 3 mod API (T3-04)
- **Depends on:** T4-03 (WIT part: stage 3 mod API)
- **Owner:** agent (cloud)

## Goal

Players' constructions become grids and back; mods drive them.

## Deliverables

- Assembly from a seed block (flood fill with mod glue rules), disassembly with snapping to 24 orientations, splitting on disconnection.
- `engine:api/grids` WIT interface linked only with the capability: assemble, disassemble, apply-force/torque (batched), grid-state, block access in grid coordinates, impact/split/sleep events.
- Fragile blocks breaking on impact.

## Acceptance criteria

- [x] Assembly → disassembly round trip leaves the world identical (test).
- [ ] A test mod lifts and turns a grid through the API.
