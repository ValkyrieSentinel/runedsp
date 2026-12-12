//! MIDI events as the engine sees them: short channel messages with a sample
//! offset inside the current block.
//!
//! Everything here is allocation-free once constructed, so it is safe to use
//! on the audio thread.

/// One short MIDI channel message (note on/off, CC, pitch bend, ...), placed at
/// `offset` samples from the start of the block it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiEvent {
    pub offset: u32,
    pub data: [u8; 3],
}

impl MidiEvent {
    pub const fn new(offset: u32, data: [u8; 3]) -> Self {
        Self { offset, data }
    }

    pub const fn note_on(offset: u32, channel: u8, key: u8, velocity: u8) -> Self {
        Self::new(
            offset,
            [0x90 | (channel & 0x0F), key & 0x7F, velocity & 0x7F],
        )
    }

    pub const fn note_off(offset: u32, channel: u8, key: u8) -> Self {
        Self::new(offset, [0x80 | (channel & 0x0F), key & 0x7F, 0])
    }

    /// Parses raw bytes as they come from JACK. Only channel messages are kept;
    /// SysEx, system common and realtime messages return `None`.
    pub fn from_bytes(offset: u32, bytes: &[u8]) -> Option<Self> {
        let status = *bytes.first()?;
        if !(0x80..0xF0).contains(&status) {
            return None;
        }
        let needed = match status & 0xF0 {
            0xC0 | 0xD0 => 2,
            _ => 3,
        };
        if bytes.len() < needed {
            return None;
        }
        let mut data = [status, 0, 0];
        data[1..needed].copy_from_slice(&bytes[1..needed]);
        Some(Self::new(offset, data))
    }

    pub fn channel(&self) -> u8 {
        self.data[0] & 0x0F
    }

    /// `Some((key, velocity))` for a note on with velocity > 0.
    pub fn as_note_on(&self) -> Option<(u8, u8)> {
        (self.data[0] & 0xF0 == 0x90 && self.data[2] > 0).then_some((self.data[1], self.data[2]))
    }

    /// `Some(key)` for a note off, including the "note on with velocity 0" form.
    pub fn as_note_off(&self) -> Option<u8> {
        match self.data[0] & 0xF0 {
            0x80 => Some(self.data[1]),
            0x90 if self.data[2] == 0 => Some(self.data[1]),
            _ => None,
        }
    }
}

/// A fixed-capacity list of events for one block. The capacity is reserved up
/// front; pushing past it drops the event and counts it instead of growing.
pub struct EventBuffer {
    events: Vec<MidiEvent>,
    dropped: u64,
}

impl EventBuffer {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            events: Vec::with_capacity(capacity),
            dropped: 0,
        }
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    /// Adds an event. Returns `false` (and counts a drop) when full.
    pub fn push(&mut self, event: MidiEvent) -> bool {
        if self.events.len() == self.events.capacity() {
            self.dropped += 1;
            return false;
        }
        self.events.push(event);
        true
    }

    /// Stable sort by offset, in place and without allocating. Insertion sort:
    /// the lists are short and almost sorted already (two sorted runs merged).
    /// Stability matters, a note off and a note on for the same key at the same
    /// offset must keep their order.
    pub fn sort_by_offset(&mut self) {
        let ev = &mut self.events;
        for i in 1..ev.len() {
            let mut j = i;
            while j > 0 && ev[j - 1].offset > ev[j].offset {
                ev.swap(j - 1, j);
                j -= 1;
            }
        }
    }

    pub fn as_slice(&self) -> &[MidiEvent] {
        &self.events
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Total number of events dropped because the buffer was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_channel_messages_only() {
        assert_eq!(
            MidiEvent::from_bytes(5, &[0x91, 60, 100]),
            Some(MidiEvent::new(5, [0x91, 60, 100]))
        );
        assert_eq!(
            MidiEvent::from_bytes(0, &[0xC2, 7]),
            Some(MidiEvent::new(0, [0xC2, 7, 0]))
        );
        assert_eq!(MidiEvent::from_bytes(0, &[0xF8]), None); // clock
        assert_eq!(MidiEvent::from_bytes(0, &[0xF0, 1, 2, 0xF7]), None); // sysex
        assert_eq!(MidiEvent::from_bytes(0, &[0x90, 60]), None); // truncated
        assert_eq!(MidiEvent::from_bytes(0, &[]), None);
    }

    #[test]
    fn note_helpers() {
        assert_eq!(
            MidiEvent::note_on(0, 0, 60, 90).as_note_on(),
            Some((60, 90))
        );
        assert_eq!(MidiEvent::new(0, [0x90, 60, 0]).as_note_on(), None);
        assert_eq!(MidiEvent::new(0, [0x90, 60, 0]).as_note_off(), Some(60));
        assert_eq!(MidiEvent::note_off(0, 3, 61).as_note_off(), Some(61));
        assert_eq!(MidiEvent::note_off(0, 3, 61).channel(), 3);
    }

    #[test]
    fn buffer_is_bounded_and_sort_is_stable() {
        let mut buf = EventBuffer::with_capacity(4);
        assert!(buf.push(MidiEvent::note_on(10, 0, 60, 100)));
        assert!(buf.push(MidiEvent::note_off(3, 0, 60)));
        assert!(buf.push(MidiEvent::note_on(3, 0, 60, 80)));
        assert!(buf.push(MidiEvent::note_on(0, 0, 64, 80)));
        assert!(!buf.push(MidiEvent::note_on(0, 0, 65, 80)));
        assert_eq!(buf.dropped(), 1);

        buf.sort_by_offset();
        let offsets: Vec<u32> = buf.as_slice().iter().map(|e| e.offset).collect();
        assert_eq!(offsets, vec![0, 3, 3, 10]);
        // the off at 3 was pushed before the on at 3 and stays first
        assert_eq!(buf.as_slice()[1].as_note_off(), Some(60));
        assert_eq!(buf.as_slice()[2].as_note_on(), Some((60, 80)));
    }
}
