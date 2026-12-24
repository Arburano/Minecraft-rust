# Instances

Capability: `instances` ([ADR-0018](../adr/0018-engine-capabilities-per-build.md)). Status: implemented (T4-09). An instance is a private, temporary dimension made from a template for a party, and dropped afterwards (owner decision 2026-11-27: dungeons both in reserved world sites and in instances).

## Template

A dimension definition ([dimensions.md](dimensions.md)) with an `[instance]` table is a template. No world of it runs at start.

```toml
# data/dimensions/crypt.toml
id = "crypt"
generator = "worldgen/crypt.toml"
height = [0, 128]
sky = "fixed"
[instance]
template = "templates/crypt"  # folder under the module's data/; optional
limit = 4                     # live instances of this template
idle_seconds = 60             # removed after this long with nobody inside
spawn = [8.5, 101.0, 8.5]     # where players arrive; optional
```

- The **stored area** is a column store, the same folder a dimension saves (`world.redb` and `region/`, T1-02). To make one: build the area in a dimension with the same height, then copy that dimension's folder into the module.
- Columns the template does not hold come from its generator, with the same seed for every instance of the template.
- A template cannot have `[[transition]]` zones, nothing can have a transition into one, and the overworld cannot be one.
- A build with a template needs a mod that requires `instances`, or the server does not start.

## Lifecycle

- **Create** (`InstanceControl::create(template, party)`): the template folder is copied to `<world>/instances/<n>/` and a `World` starts over the copy, with one generation thread and one region thread. Limits: the template's `limit` and `ServerConfig::max_instances` (16).
- **Enter** (`enter(player, n)`): only a party member (an empty party admits anyone). The dimension and position the player came from are remembered. A player already in an instance leaves it first.
- **Leave** (`leave(player)`): back to the remembered place.
- **Remove** (`remove(n)`, or nobody inside for `idle_seconds`): everyone is returned, the world stops and the folder is deleted.

Instances do not outlive the server: `<world>/instances/` is emptied at start. A player who quits, or is saved while inside, is saved at the place it came from, so it rejoins there, not in the instance.

The server API is `Server::instances()`; mods get it with the mod API (stage 3). Do not call it from the world thread. On offline servers (development and tests) the chat commands `/instance <template>` (create for yourself and enter) and `/instance leave` do the same.

## Wire and client

No protocol change. A template has its own index among the build's dimensions, so the client gets an ordinary `Spawn` for it, with its bounds and player gravity, and starts its map again. All instances of one template share the index; this is why a player cannot go from one straight into another.

## Not in instances (follow-ups)

- Far LOD and voxel LOD: the view ends at the render distance.
- Moving grids and zones.
- Keeping a template's entities: only blocks and biomes are stored.

## Cost (measured)

Cloud VM, release, `cargo test --release -p client --test instances -- --nocapture`, 4 runs, server and one client in one process:

- 10 and then 40 more create/remove cycles with nobody inside: 36–40 MiB both times, 14 threads.
- With a player entering each one: 68–69 MiB after 10 runs, 80–84 MiB after 20, 50 threads both times. The growth levels off (98 MiB after 75 runs in one run) and comes from glibc's per-thread arenas: with `MALLOC_ARENA_MAX=1` it stays at 30–33 MiB over 75 runs.
