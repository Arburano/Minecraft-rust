# How to write mods

This guide is for mod authors. Status: the Rust SDK exists (section 3, API 0.2); `engine-cli` is still being built (T3-05), so sections 2, 4 and 5 show the target commands. Client code is T3-06.

## 1. Start with data

Most content is a datapack: blocks, items, recipes, loot, biomes, zones. Code is needed only for behavior that data cannot describe. See [datapacks.md](datapacks.md).

## 2. Create a mod

```bash
engine-cli new copper_pipes      # template: mod.toml, data/, assets/, src/lib.rs
cd copper_pipes
engine-cli dev                   # local server + client, hot reload of data, assets and .wasm
```

## 3. Behavior in code (Rust → wasm32-wasip2)

The full example is [`mods/examples/copper_pipes`](../../mods/examples/copper_pipes/src/lib.rs); the headless test `crates/server/tests/sdk.rs` runs it. Its core:

```rust
use engine_mod_sdk::prelude::*;

#[derive(Component, Default)]
#[replicate]                      // only for side = "both"
struct Flow { amount: u16 }

#[mod_init]                       // #[mod_init(grids)] to receive grid events
fn init(app: &mut ModApp) {
    app.component::<Flow>("copper_pipes:flow")
       .system("flow", Phase::Simulate, flow_system)   // access is derived from the signature
       .every_n_ticks(2)
       .on::<BlockPlaced>(on_placed)
       .command("pipes", "water in the pipes around you", on_pipes);
}

fn flow_system(region: &mut Region, mut pipes: Query<(&BlockPos, &mut Flow)>) {
    let mut moves = Vec::new();
    for (pos, flow) in pipes.iter() {
        moves.push((pos, pos.down(), flow.amount / 2));
    }
    for (from, below, amount) in moves {
        if let Some(mut flow) = pipes.get_mut(from) {
            flow.amount -= amount;
        }
        if !region.contains(below) {
            region.send_to(below, "copper_pipes:transfer", &(below, amount));
        } else if let Some(mut flow) = pipes.get_mut(below) {
            flow.amount += amount;
        }
    }
}                                  // changed values are written back in one call
```

(The example also checks that the block below is a pipe.)

What matters here:

- State (`Flow`) lives in the host, not in the mod's static variables. It is attached to the block's position and moves and is saved with its column.
- A query loads every value of its component in the region with one call and writes the changed ones back with one call. A system takes at most one query: `(&BlockPos, &C)`, `(&BlockPos, &mut C)`, `(&Entity, &C)` or `(&Entity, &mut C)`.
- A neighboring region only through `send_to`; it arrives on the next tick (`app.on_message`).
- Block changes (`region.set_block`) are sent in one batch.
- Events: `app.on::<BlockPlaced | BlockBroken | PlayerJoined | PlayerLeft>(handler)`.
- Zones and grids: the raw bindings `engine_mod_sdk::engine::api::{zones, grids}` ([wasm-api.md](wasm-api.md#interfaces-added-in-02)); each needs its capability.

The crate is a `no_std` `cdylib` that depends on the SDK under the name `engine_mod_sdk`, and for now includes the allocator export of the examples (`#[path = ".../hello/src/allocator.rs"] mod allocator;`, ADR-0012; [ADR-0026](../adr/0026-guest-allocator-in-the-sdk.md) proposes to move it into the SDK). Build and install:

```bash
CARGO_PROFILE_RELEASE_PANIC=abort cargo build -p copper-pipes-mod --target wasm32-wasip2 --release
cp target/wasm32-wasip2/release/copper_pipes_mod.wasm <mods>/copper_pipes/build/server.wasm
```

## 4. Tests

```bash
engine-cli test       # headless server: fixed seed, N ticks, state checks; fuel instead of epoch → repeatable
engine-cli bench      # mod time per tick and memory; fails if it exceeds [budget]
```

## 5. Publishing

```bash
engine-cli publish    # check, build, ed25519 signing, upload to the registry
```

## 6. Performance debugging

- `/profile mods` on the server — each mod's time per tick by region.
- Rules — [performance-rules.md](performance-rules.md).

## Other languages

Any language with WASI 0.2 Component Model support (C, Zig, Go via TinyGo, AssemblyScript) against the same WIT. The official SDK is Rust; the second language is stage 7.
