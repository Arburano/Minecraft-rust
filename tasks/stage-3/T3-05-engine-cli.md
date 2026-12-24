# T3-05. engine-cli: new, dev, test, bench, publish

- **Status:** todo
- **Depends on:** T3-04
- **Owner:** agent (cloud)

## Goal

The author's tool of [writing-mods.md](../../docs/modding/writing-mods.md).

## Deliverables

- `new` (template), `dev` (server with hot reload of data and code), `test` (headless, fixed seed, fuel instead of epoch), `bench` (fails over `[budget].tick_ms`).
- `publish`: validate, build, pack into one archive with per-file SHA-256 and an ed25519 signature. Upload waits for the registry (T3-09).

## Acceptance criteria

- [ ] An end-to-end test: `new`, build, `test`, `bench`, `publish` on the template.
- [ ] Two `test` runs give the same result.
