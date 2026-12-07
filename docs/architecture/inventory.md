# Inventory, items and game modes (T1-57)

The player has an inventory of item stacks and plays in one of two game modes. The server owns both; the client predicts them with the same code (`sim::inventory`), like movement.

## Items

- **An item is a block for now.** Every block state of the build is an item unless its file says `item = false` (water). Items of one block share its first state (`Registry::item_of`); the creative catalog lists `Registry::items()` in registry order.
- **Drops** (`drop` in the block file, datapacks.md): what digging gives in survival. Omitted: the block itself; `""`: nothing (glass, leaves); `"ns:block"`: another block (stone gives cobblestone, grass gives dirt). `Registry::drop_of(state)` returns the item, or `None`.
- Not done yet: items that are not blocks (tools, food), item entities on the ground. A drop that does not fit in a full inventory is lost.

## Inventory

- 36 slots (`sim::inventory::SLOTS`): 0–8 are the hotbar, 9–35 the main inventory. A stack holds one item, 1–64 (`MAX_STACK`).
- All changes are `Action`s applied by `Inventory::apply(action, mode, is_item)`, which returns whether anything changed:

| Action | Survival | Creative |
| --- | --- | --- |
| `Use { slot, item }` (placing a block) | takes one item from the slot if it holds `item`; refused otherwise | always allowed, takes nothing |
| `Gain { item }` (digging) | adds to existing stacks of the item, then to the first empty slot (hotbar first) | nothing (creative gives no drops) |
| `Move { from, to, count }` | moves `count` items: onto an empty slot or a stack of the same item (up to 64); a whole stack onto another item swaps them | same |
| `Set { slot, stack }` (the catalog) | refused | sets or clears a slot; the item must be a real item |

## Game modes

- `GameMode::{Survival, Creative}`. Creative: flight (double-tap Space), instant digging, any item from the catalog, placing uses nothing, digging gives nothing. Survival: no flight, digging takes `1.5 s × hardness` (T1-38), placing needs the item and uses one, digging gives the drop.
- The server masks the flight toggle in survival, and switching to survival ends flight; the client's prediction does the same, and a mismatch is corrected through the usual state-hash check.
- `GameModeRules { default, allow_switch }` on the server (`ServerConfig::game_modes`): the mode of a new player and whether players may switch themselves. Default: creative, switching allowed (what servers did before T1-57). Single-player passes the world's mode: the create-world screen offers survival (default) or creative and saves it in `world.toml` (`game_mode`); older worlds without it are creative. Who may switch on public servers is open question 26.
- Mode and inventory are saved in the player file (`game_mode`, `inventory` as `{ slot, item = "ns:block", count }`), so they survive a restart and a registry change.

## Protocol (version 11)

- `ClientEvent::Place` carries the slot it places from. `ClientEvent::Inventory { seq, action }` sends a `Move` or `Set`; its `seq` is shared with `Dig` and `Place`.
- The server applies inventory actions in its region edit queue, in order with digs and places, and after the queue answers every changed player with `ServerEvent::Inventory { ack, slots }`: all 36 slots and the last `seq` applied.
- `ClientEvent::SetGameMode` asks to switch; the server answers with `ServerEvent::GameMode` (also sent on spawn).

## Client

- **Prediction:** every dig, place and inventory action is applied to the local inventory at once and kept in a queue with its `seq`. When the server's inventory arrives, the entries up to `ack` are dropped and the rest are replayed on top of it, so the hotbar never flickers.
- **Inventory screen (E):** the hotbar below the main inventory; in creative the catalog with a search box above. Left click picks up a stack and puts it down (or swaps); right click picks up half or puts down one. In creative, clicking the catalog takes a full stack (right click: one), and putting a held stack on the catalog deletes it. The held stack stays in its slot until put down (the screen draws it at the cursor and leaves the slot empty); closing the screen drops nothing.
- **Mode switcher (F4):** hold F4; F5, the wheel or a click moves to the next mode; release F4 to switch; Esc cancels.
- **Middle click** picks the targeted block: selects a hotbar slot that holds it; otherwise creative puts a full stack into the selected slot, and survival moves a stack of it from the main inventory there (a different item swaps out).

## Tests

- `world`: `registry::tests::drops_and_items`.
- `sim`: `inventory::tests` (stacking, survival use and gain, moves and swaps, creative set).
- `protocol`: samples of every new event, `inventory_events_are_bounded`, golden files.
- `server`: `tests/inventory.rs` — drops, an empty or wrong slot refused, survival `Set` refused, mode switch, water not an item, creative uses nothing and gives nothing, moves, saving.
- `client`: the menu preview renders `inventory-creative`, `inventory-survival` and `mode-switcher`.
