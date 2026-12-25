# T2-12. Far-LOD changes only to players that ask for far LOD

- **Status:** done
- **Depends on:** T2-09, T1-59
- **Owner:** agent (cloud)

## Goal

Found by the T2-09 harness: the server sent `LodSectionsChanged` and `LodChanged` to every player, also to clients that never ask for far LOD, and on a fresh world this alone broke the traffic budget.

## Deliverables

- A player is told about far-LOD changes only after its client asked for that kind of data (voxel sections or tiles).

## Acceptance criteria

- [x] Traffic measured before and after with the same harness run.
