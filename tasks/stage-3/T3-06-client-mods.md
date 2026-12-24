# T3-06. Client-side mods and component replication

- **Status:** todo
- **Depends on:** T3-03
- **Owner:** agent (cloud)

## Goal

`side = client` and `side = both` mods run on the client; replicated components reach it.

## Deliverables

- A client host with no file or network access by default; the client never receives a server `.wasm`.
- Replication of `replicate = true` components with their schema hash in the handshake (the field is reserved, T2-01).

## Acceptance criteria

- [ ] Tests over a real connection: a component set on the server is read by the client mod; a schema mismatch is a clear error.
- [ ] Client frame time with the test mod, measured.

## Out of scope

UI widgets and render passes from mods.
