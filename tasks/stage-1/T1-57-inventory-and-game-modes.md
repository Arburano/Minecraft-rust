# T1-57. Inventory, items and game modes

- **Status:** done (2026-12-07, cloud; owner: look and feel check in the game)
- **Depends on:** T1-38, T1-49, T2-08
- **Owner:** agent (cloud)

## Goal

Owner request (2026-12-07): "add an inventory and all items; split the game into survival and creative (switch the mode by holding F4 and cycling with F5, the wheel or the mouse); flight in creative".

## Deliverables

- **Items:** every block of the build is an item unless `item = false`; `drop` in block files (stone → cobblestone, grass → dirt, glass and leaves → nothing). `Registry::drop_of`, `items`, `item_of`.
- **`sim::inventory`:** `GameMode`, `ItemStack`, a 36-slot `Inventory` and its `Action`s, shared by the server and the client's prediction.
- **Protocol version 11:** `Place` with a slot, `Inventory` and `SetGameMode` from the client, `Inventory` and `GameMode` from the server.
- **Server:** inventory actions in the region edit queue; survival uses items when placing and gains drops when digging; flight only in creative; `GameModeRules`; mode and inventory saved with the player.
- **Client:** predicted inventory; the inventory screen (E) with the creative catalog and search; the F4 mode switcher; middle click picks a block; counts on the hotbar; instant digging in creative; the mode chosen when a world is created.
- **Docs:** [inventory.md](../../docs/architecture/inventory.md), networking-protocol.md (version 11), datapacks.md (`drop`, `item`), client-menu-and-updater.md (controls), open question 26.
- **Tests:** see inventory.md, "Tests".

## Out of scope / follow-up

- Items that are not blocks (tools, food), item entities on the ground (a drop is lost if the inventory is full), health and hunger, crafting.
- Shift-click to move a stack between the hotbar and the main inventory.
- Who may switch modes on public servers (open question 26).
