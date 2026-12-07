# T1-58. Inventory, items and game modes — report

## What was done

- **`world`:** block files get `drop` (omitted = the block itself, `""` = nothing, `"ns:block"` = another block) and `item` (`false` = not an item). `Registry::drop_of`, `items`, `is_item`, `item_of`; an unknown drop is a registry error. Base-game data: stone drops cobblestone, grass block drops dirt, glass and all leaves drop nothing, water is not an item.
- **`sim::inventory` (new):** `GameMode` (survival, creative), `ItemStack`, a 36-slot `Inventory` (hotbar first) and `Action::{Use, Gain, Move, Set}` with the mode rules. Deterministic and shared by the server and the client prediction.
- **`protocol` (version 11):** `Place.slot`; `ClientEvent::{Inventory, SetGameMode}`; `ServerEvent::{Inventory, GameMode}`; `WireStack`, `InventoryAction`; bounds checked on decode. Golden files refreshed (only the header changed).
- **`server`:** inventory actions go through the region edit queue with digs and places, so `seq` orders all of them; the inventory is sent after the queue to every changed player, with the last `seq` as `ack`. Survival uses an item to place and gains the drop when digging; the flight toggle is masked outside creative and switching to survival ends flight. `GameModeRules` (default creative with switching, so existing servers, bots and tests behave as before); single-player passes the world's mode. Mode and inventory are saved in the player file by item name.
- **`client`:** predicted inventory (pending actions replayed on top of each server inventory); the inventory screen (E) with the creative catalog and search; the F4 switcher (F5, wheel or click cycles, release switches, Esc cancels); middle click picks the targeted block; item counts on the hotbar (the fixed `HOTBAR` list is gone: the hotbar is the first 9 slots); instant digging in creative; a mode choice on the create-world screen (survival by default; worlds without one are creative). Strings in English and Ukrainian.
- **Docs:** new `docs/architecture/inventory.md`; networking-protocol.md (version 11), datapacks.md (`drop`, `item`), client-menu-and-updater.md (controls), open question 26, docs index.
- **Checks (cloud VM, release):** `cargo fmt --all`; `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --all-features` clean; tests of `world`, `sim`, `protocol` and `client` (258 passed) and `server --all-features` (50 passed), one run each on the cloud VM. The new `server/tests/inventory.rs` covers drops, refused places from an empty or wrong slot, survival `Set` refused, the mode switch, water not an item, creative using and dropping nothing, moves and saving. The menu preview draws the creative and survival inventory and the switcher. No benchmarks: the changes are not in the hot loop (inventory actions are rare events).

## What went wrong

- The menu preview first rendered the new windows faded: egui windows fade in over time and the preview did not advance the clock. The preview now advances `RawInput::time` per frame.
- `water.toml`'s `item = false` was first appended inside its `[physics]` table, where it was ignored; moved above the table.
- The open question was first numbered 37 in the code; renumbered to 26, the next free number.
- Two existing tests broke and were fixed: the client's break-time test now switches to survival (new worlds are creative, where digging is instant), and the server's streaming test stopped reading its events stream at the first event that was not `ForgetColumn` — the game mode and inventory now come first, the closed stream ended the connection. It now skips other events.
- The task was first numbered T1-57, but T1-57 was taken in `main` by the shader line-endings fix (PR #58) at the same time; renumbered to T1-58 when merging `main`. The first commits on the branch still say T1-57.
- Small compile errors on the way (a `?` inside a closure, a test variable named `drop` shadowing `drop()`, a borrowed temporary from `format!`), and one clippy `collapsible_if`. All fixed.

## Issues encountered

- "All items" means all blocks of the build: the engine has no items that are not blocks yet (tools, food), and no item entities, so a drop that does not fit in a full inventory is lost. No health, hunger or crafting, so survival is limited for now.
- Who may switch modes is open question 26: for now everyone may (F4), which suits offline and private servers only.
- Not done: shift-click between the hotbar and the main inventory; dragging to spread a stack.
- Blocks of `overworld_plus` have no translated names yet, so the inventory shows them in title case from the id.
- The owner should check the look and feel in the game (inventory screen, switcher, survival digging); the cloud only sees the egui preview.
