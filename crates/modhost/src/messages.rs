//! `message` events packed into shared buffers (`guest-messages`, T3-01).

/// The payloads of one batch exceed what its 32-bit offsets can address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("message batch payload exceeds 4 GiB")]
pub struct MessageBatchFull;

/// `message` events in the layout of `guest-messages.on-messages`: distinct
/// channel names, two header words per message and one payload buffer.
///
/// Keep one and [`clear`](Self::clear) it between ticks: after it has reached
/// its working size, pushing allocates only for the first message of each
/// channel in a batch. Channels are found by linear search, which fits the few
/// channels a mod listens to.
#[derive(Clone, Debug, Default)]
pub struct MessageBatch {
    channels: Vec<String>,
    headers: Vec<u32>,
    payload: Vec<u8>,
}

impl MessageBatch {
    /// An empty batch.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a message after the ones already in the batch.
    pub fn push(&mut self, channel: &str, payload: &[u8]) -> Result<(), MessageBatchFull> {
        let end = self
            .payload
            .len()
            .checked_add(payload.len())
            .and_then(|end| u32::try_from(end).ok())
            .ok_or(MessageBatchFull)?;
        let index = match self.channels.iter().position(|name| name == channel) {
            Some(index) => index,
            None => {
                self.channels.push(channel.to_owned());
                self.channels.len() - 1
            }
        };
        self.payload.extend_from_slice(payload);
        self.headers.extend_from_slice(&[index as u32, end]);
        Ok(())
    }

    /// Removes every message and keeps the buffers.
    pub fn clear(&mut self) {
        self.channels.clear();
        self.headers.clear();
        self.payload.clear();
    }

    /// Number of messages.
    pub fn len(&self) -> usize {
        self.headers.len() / 2
    }

    /// Whether the batch holds no message.
    pub fn is_empty(&self) -> bool {
        self.headers.is_empty()
    }

    /// The messages as `(channel, payload)`, in the order they were pushed.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let mut start = 0;
        self.headers.chunks_exact(2).map(move |header| {
            let end = header[1] as usize;
            let payload = &self.payload[start..end];
            start = end;
            (self.channels[header[0] as usize].as_str(), payload)
        })
    }

    pub(crate) fn channels(&self) -> &[String] {
        &self.channels
    }

    pub(crate) fn headers(&self) -> &[u32] {
        &self.headers
    }

    pub(crate) fn payload(&self) -> &[u8] {
        &self.payload
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_keep_their_order_channels_and_payloads() {
        let mut batch = MessageBatch::new();
        let messages: [(&str, &[u8]); 4] =
            [("a:x", b"1"), ("a:y", b""), ("a:x", b"23"), ("", b"4")];
        for (channel, payload) in messages {
            batch.push(channel, payload).expect("small batch");
        }
        assert_eq!(batch.len(), 4);
        assert_eq!(batch.iter().collect::<Vec<_>>(), messages);
        assert_eq!(batch.channels(), ["a:x", "a:y", ""]);
        batch.clear();
        assert!(batch.is_empty());
        assert!(batch.iter().next().is_none());
    }
}
