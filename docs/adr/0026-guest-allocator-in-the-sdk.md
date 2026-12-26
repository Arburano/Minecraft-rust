# 0026. The canonical-ABI allocator export lives in the mod SDK

Status: Proposed

## Context

A mod must be a `no_std` guest: the Rust standard library for `wasm32-wasip2` imports WASI interfaces (environment, clocks, standard streams), which the host refuses (checked again in T3-04 with an empty `std` `cdylib`). Such a guest has to export `cabi_realloc` itself, which takes `unsafe`. [ADR-0012](0012-no-std-guest-allocator.md) allows that in one module, `mods/examples/hello/src/allocator.rs`. Every mod needs it, and third-party mods do not live in this repository.

T3-04 ships the SDK without it: the `copper_pipes` example includes the approved module by path, and a mod outside the repository has to copy the file.

## Decision

Move the module into `crates/mod-sdk` (compiled only for `wasm32`), with the same contract and safety argument as ADR-0012, and have it export `cabi_realloc` for every mod that uses the SDK. The SDK becomes the only place where `unsafe` is allowed for guests; ADR-0012's exception for the example module ends.

## Consequences

- A mod has no `unsafe` code and no extra file.
- The `unsafe` module is in a library that every mod links; a change to it needs the same review as the host boundary.
- `mods/examples/hello` and `copper_pipes` drop their `allocator` module.

## Alternatives considered

- Leave it in the example and let authors copy it: copies drift, and `engine-cli new` would generate `unsafe` code into every mod.
- Let mods use `std` and provide WASI interfaces: adds a clock and ambient I/O that the contract deliberately leaves out.
