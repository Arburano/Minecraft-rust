//! Generated guest bindings for the engine:api 0.1 component contract.

#![no_std]

#[allow(missing_docs)]
mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "mod-world",
        pub_export_macro: true,
    });
}

pub use bindings::*;

/// The optional `guest-messages` export (engine:api 0.1.1): `message` events
/// delivered in bulk. A mod implements [`messages::Guest`] next to the main
/// `Guest` trait and calls `export_messages!` next to `export!`.
pub mod messages {
    mod generated {
        #![allow(missing_docs)]
        wit_bindgen::generate!({
            path: "../../wit",
            world: "message-world",
            pub_export_macro: true,
            export_macro_name: "export_messages",
        });
    }

    pub use generated::exports::engine::api::guest_messages::Guest;
    pub use generated::*;

    /// Splits the arguments of `on-messages` into `(channel, payload)` pairs,
    /// in order. Stops at the first malformed header.
    pub fn iter<'a, C: AsRef<str>>(
        channels: &'a [C],
        headers: &'a [u32],
        payload: &'a [u8],
    ) -> impl Iterator<Item = (&'a str, &'a [u8])> {
        let mut start = 0;
        headers.chunks_exact(2).map_while(move |header| {
            let channel = channels.get(header[0] as usize)?;
            let end = header[1] as usize;
            let bytes = payload.get(start..end)?;
            start = end;
            Some((channel.as_ref(), bytes))
        })
    }
}
