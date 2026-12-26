//! Copper pipes: each placed pipe holds water and passes half of it to the
//! pipe below, every other tick. `/pipes` says how much the region holds.

#![cfg_attr(target_arch = "wasm32", no_std)]

// `cabi_realloc` needs `unsafe`, which ADR-0012 allows in this one module
// (ADR-0026 proposes to move it into the SDK).
#[cfg(target_arch = "wasm32")]
#[path = "../../hello/src/allocator.rs"]
mod allocator;

#[cfg(target_arch = "wasm32")]
mod pipes {
    extern crate alloc;

    use alloc::format;
    use alloc::vec::Vec;

    use engine_mod_sdk::prelude::*;

    const PIPE: &str = "copper_pipes:pipe";
    const TRANSFER: &str = "copper_pipes:transfer";
    /// Water in a freshly placed pipe.
    const FILL: u16 = 64;

    #[derive(Component, Default)]
    #[replicate]
    struct Flow {
        amount: u16,
    }

    #[mod_init]
    fn init(app: &mut ModApp) {
        app.component::<Flow>("copper_pipes:flow")
            .system("flow", Phase::Simulate, flow_system)
            .every_n_ticks(2)
            .on::<BlockPlaced>(on_placed)
            .on::<BlockBroken>(on_broken)
            .on_message(on_transfer)
            .command("pipes", "water in the pipes around you", on_pipes);
    }

    fn flow_system(region: &mut Region, mut pipes: Query<(&BlockPos, &mut Flow)>) {
        let pipe = region.state_id(PIPE);
        let mut moves = Vec::new();
        for (pos, flow) in pipes.iter() {
            let half = flow.amount / 2;
            if half == 0 {
                continue;
            }
            let below = pos.down();
            if !region.contains(below) || region.block(below) == pipe {
                moves.push((pos, below, half));
            }
        }
        for (from, below, amount) in moves {
            if let Some(mut flow) = pipes.get_mut(from) {
                flow.amount -= amount;
            }
            if !region.contains(below) {
                region.send_to(below, TRANSFER, &(below, amount));
            } else if let Some(mut flow) = pipes.get_mut(below) {
                flow.amount = flow.amount.saturating_add(amount);
            }
        }
    }

    fn on_placed(region: &mut Region, placed: &BlockPlaced) {
        if Some(placed.state) == region.state_id(PIPE) {
            region.set(placed.pos, &Flow { amount: FILL });
        }
    }

    fn on_broken(region: &mut Region, broken: &BlockBroken) {
        if Some(broken.state) == region.state_id(PIPE) {
            region.remove::<Flow>(broken.pos);
        }
    }

    fn on_transfer(region: &mut Region, message: Message<'_>) {
        if message.channel != TRANSFER {
            return;
        }
        if let Some((pos, amount)) = message.decode::<(BlockPos, u16)>()
            && let Some(mut flow) = region.get::<Flow>(pos)
        {
            flow.amount = flow.amount.saturating_add(amount);
            region.set(pos, &flow);
        }
    }

    fn on_pipes(region: &mut Region, command: Command<'_>) {
        let (count, total) = region.sum::<Flow>(|flow| u64::from(flow.amount));
        region.reply(command.player, &format!("{count} pipes hold {total}"));
    }
}
