# T2-12. Far-LOD changes only to players that ask for far LOD

## What was done

The connection task tells the world when a client sends its first `LodRequest` or `LodSectionRequest`; only those players get `LodChanged` or `LodSectionsChanged`. No protocol change: an empty request subscribes too.

Measured with `stage2-exit --count 20 --groups 1 --warmup 30 --seconds 30 --runs 1` (cloud VM, 4 vCPU, loopback, **1 run each**), busiest bot without chunk streaming, received with UDP/IP headers: **81.7 kbit/s before, 33.3 kbit/s after** (budget 50). Busiest bot overall: 122.9 before, 76.0 after. Tick p99 was 2.3 ms and 5.5 ms; with one run each on a shared VM this says nothing about the change.

`cargo test --release -p server --test join`: 6 passed.

## What went wrong

The first test change opened a second event stream; the server reads only one per client.

## Issues encountered

- Players that do ask for far LOD still get every changed section of their dimension, however far. Filtering by distance needs the client's far view distance on the server.
- A section that completes between the first request and the world seeing the subscription is not announced to that player (a window of at most one tick, once per session).
