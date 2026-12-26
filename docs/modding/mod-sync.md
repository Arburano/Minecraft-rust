# Mod sync: a server's mods on the client (T3-07)

A player who joins a server gets the mods they lack. The wire messages are in [networking-protocol.md](../architecture/networking-protocol.md), "Mod sync"; the code is `crates/modsync` (packages, signatures, cache), `server::conn` (serving) and `client::mod_sync` (download and menu).

## What is sent

One **package** per mod of the server's build, except `side = "server"` mods, of which a client gets nothing:

- `mod.toml`;
- everything under `data/` and `assets/`;
- the `[wasm] client` component.

The server component, sources, `mod.sig` and hidden files (names starting with `.`) stay on the server. **Everything under `data/` and `assets/` reaches every player**: do not keep secrets there. Symbolic links are refused.

A package is a canonical archive (sorted paths, then file bytes), transferred zstd-compressed. Its SHA-256 (uncompressed) is its address.

| Limit | Value |
| --- | --- |
| Package, uncompressed | 32 MiB |
| Package, as transferred | 33 MiB |
| All packages of a server, uncompressed | 128 MiB |
| Mods | 64 |
| Files per package | 4,096 |
| Path length, folder depth | 256 bytes, 16 |

Paths use `/`, segments of `A-Z a-z 0-9 . _ + -` that neither start nor end with a dot and are not reserved on Windows (`con`, `nul`, `com1`, …). Two paths may not differ only in case, and a file may not also be a folder. Anything else (`..`, absolute paths, backslashes, drive letters) is refused. A server whose mods break these rules does not start.

## Signing

The publisher signs a mod; the server operator only copies the folder.

```bash
cargo run -p engine-cli -- keygen publisher.key          # once; keep it secret
cargo run -p engine-cli -- sign --key publisher.key mods/copper_pipes
```

`sign` writes `mod.sig` in the mod folder: the ed25519 public key and a signature over the mod's id, version and package hash. Sign again after any change to the files a client gets; a server refuses to start with a signature that does not match.

## Trust (open question 28, "for now")

- There is no registry. A publisher's key is trusted **on first use, after the player agrees**: the menu shows the key's fingerprint, its mods and the download size before anything is fetched. Data-only mods are asked about too.
- The client remembers which key each mod id came from and **refuses the same id from another key**. To accept a publisher's new key, remove the mod's line under `[mods]` in `modcache/trust.toml`.
- A mod the player does not already have must be signed. A mod whose files are identical to an installed one (the base game, normally) needs no signature (open question 41).

## Client steps

1. **Check:** connect, receive the manifest, compare each entry with the installed mod of that id and with the cache; verify signatures and pinned keys. Disconnect.
2. **Ask** the player, if any publisher is new.
3. **Install:** connect again (the manifest must be unchanged), download what is missing, never more than the announced size. For each package: verify the signature, the size and SHA-256, then the paths, then that `mod.toml` is the announced mod and that there are no other files; unpack into a staging folder and rename into the cache.
4. **Load:** remember the publishers, hash every cached mod again, build the mod set in the server's load order, check the binary has its capabilities.
5. **Join** as usual. `Welcome.mod_manifest_hash` must be the synced one; if the server changed its mods in between, the client leaves and asks to join again.

The cache is `<data folder>/modcache/packages/<sha256>/`, shared by all servers. It is not cleaned automatically yet.

Client components are verified and cached but **not run**: that is T3-06, which must load them only from the set made by these steps.
