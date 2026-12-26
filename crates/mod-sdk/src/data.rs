//! The fixed encoding of component values and message payloads: fields in
//! order, little-endian, byte lists and strings prefixed with a `u32` length.
//! `#[derive(Component)]` implements it for a struct.

use alloc::string::String;
use alloc::vec::Vec;

use crate::engine::api::types::BlockPos;

/// A value a mod can store in a component or send in a message.
pub trait Data: Sized {
    /// Appends the encoding.
    fn encode(&self, out: &mut Vec<u8>);

    /// Reads a value from the front of `input`; `None` if it does not hold one.
    fn decode(input: &mut &[u8]) -> Option<Self>;

    /// The encoding alone.
    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode(&mut out);
        out
    }

    /// A value that takes all of `bytes`.
    fn from_bytes(mut bytes: &[u8]) -> Option<Self> {
        let value = Self::decode(&mut bytes)?;
        bytes.is_empty().then_some(value)
    }
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (head, tail) = input.split_at_checked(len)?;
    *input = tail;
    Some(head)
}

macro_rules! numbers {
    ($($t:ty),*) => {$(
        impl Data for $t {
            fn encode(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }

            fn decode(input: &mut &[u8]) -> Option<Self> {
                let bytes = take(input, size_of::<$t>())?;
                Some(<$t>::from_le_bytes(bytes.try_into().ok()?))
            }
        }
    )*};
}

numbers!(u8, u16, u32, u64, i8, i16, i32, i64, f32, f64);

impl Data for bool {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }

    fn decode(input: &mut &[u8]) -> Option<Self> {
        match u8::decode(input)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

impl Data for Vec<u8> {
    fn encode(&self, out: &mut Vec<u8>) {
        (self.len() as u32).encode(out);
        out.extend_from_slice(self);
    }

    fn decode(input: &mut &[u8]) -> Option<Self> {
        let len = u32::decode(input)? as usize;
        take(input, len).map(<[u8]>::to_vec)
    }
}

impl Data for String {
    fn encode(&self, out: &mut Vec<u8>) {
        (self.len() as u32).encode(out);
        out.extend_from_slice(self.as_bytes());
    }

    fn decode(input: &mut &[u8]) -> Option<Self> {
        String::from_utf8(Vec::<u8>::decode(input)?).ok()
    }
}

impl Data for BlockPos {
    fn encode(&self, out: &mut Vec<u8>) {
        self.x.encode(out);
        self.y.encode(out);
        self.z.encode(out);
    }

    fn decode(input: &mut &[u8]) -> Option<Self> {
        Some(Self {
            x: i32::decode(input)?,
            y: i32::decode(input)?,
            z: i32::decode(input)?,
        })
    }
}

impl<A: Data, B: Data> Data for (A, B) {
    fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
        self.1.encode(out);
    }

    fn decode(input: &mut &[u8]) -> Option<Self> {
        Some((A::decode(input)?, B::decode(input)?))
    }
}

impl<A: Data, B: Data, C: Data> Data for (A, B, C) {
    fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
        self.1.encode(out);
        self.2.encode(out);
    }

    fn decode(input: &mut &[u8]) -> Option<Self> {
        Some((A::decode(input)?, B::decode(input)?, C::decode(input)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::Component;

    #[derive(Component, Default, PartialEq, Debug)]
    #[replicate]
    struct Flow {
        amount: u16,
        from: i32,
    }

    #[derive(Component)]
    struct Unit;

    #[test]
    fn derived_components_round_trip_and_reject_wrong_lengths() {
        use crate::app::Component as _;
        let flow = Flow {
            amount: 513,
            from: -2,
        };
        let bytes = flow.to_bytes();
        assert_eq!(bytes, [1, 2, 0xfe, 0xff, 0xff, 0xff]);
        assert_eq!(Flow::from_bytes(&bytes), Some(flow));
        assert_eq!(Flow::from_bytes(&bytes[..5]), None);
        assert_eq!(u16::from_bytes(&bytes), None);
        const { assert!(Flow::REPLICATE && !Unit::REPLICATE) };
        assert!(Unit.to_bytes().is_empty());
    }

    #[test]
    fn strings_tuples_and_positions_round_trip() {
        let value = (BlockPos { x: -1, y: 70, z: 5 }, String::from("pipe"), true);
        let back = <(BlockPos, String, bool)>::from_bytes(&value.to_bytes()).expect("decodes");
        assert_eq!((back.0.x, back.1.as_str(), back.2), (-1, "pipe", true));
    }
}
