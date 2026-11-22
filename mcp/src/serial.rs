//! What the guest writes to a serial port: the bytes, kept as they arrive, and
//! the exit status a program says it ended with.
//!
//! A program gets output and a result out without a file by writing to the
//! modem port (the `.AOut` driver). The bytes are kept with a running count,
//! so that a caller who has read up to a count reads only what is new, and
//! the log is bounded: the oldest bytes are dropped, and the count says so.
//!
//! The exit status is a line of its own, `EXIT <n>`, which is how a program
//! says it is done; no such line means it hasn't said so (it may have
//! crashed, or hung, or not be one that does).

use snow_core::util::mac::macroman_to_utf8;

/// More than this is dropped from the front
const CAPACITY: usize = 1 << 20;

/// The bytes written to a port
#[derive(Debug, Default)]
pub struct SerialLog {
    bytes: Vec<u8>,
    /// How many bytes were dropped from the front: the count of the first
    /// byte kept
    dropped: u64,
}

/// What a read of the log found
#[derive(Debug, PartialEq, Eq)]
pub struct Read {
    /// The bytes since the cursor, as text: MacRoman, a Mac line's carriage
    /// return as a newline
    pub text: String,
    /// The cursor to read the rest from
    pub next: u64,
    /// Bytes that were dropped before they could be read, if the cursor was
    /// older than what is kept
    pub lost: u64,
}

impl SerialLog {
    pub fn write(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
        if self.bytes.len() > CAPACITY {
            let excess = self.bytes.len() - CAPACITY;
            self.bytes.drain(..excess);
            self.dropped += excess as u64;
        }
    }

    /// Everything that was ever written, counted
    pub fn total(&self) -> u64 {
        self.dropped + self.bytes.len() as u64
    }

    pub fn clear(&mut self) {
        self.dropped = self.total();
        self.bytes.clear();
    }

    /// The bytes from the count `since` on
    pub fn read(&self, since: u64) -> Read {
        let lost = self.dropped.saturating_sub(since);
        let from = since
            .saturating_sub(self.dropped)
            .min(self.bytes.len() as u64) as usize;
        Read {
            text: text_of(&self.bytes[from..]),
            next: self.total(),
            lost,
        }
    }

    /// The status of the last `EXIT <n>` line of everything kept, if there is one
    pub fn exit_status(&self) -> Option<i32> {
        text_of(&self.bytes)
            .lines()
            .rev()
            .find_map(|line| line.trim().strip_prefix("EXIT ")?.trim().parse().ok())
    }
}

fn text_of(bytes: &[u8]) -> String {
    // A line ends with a carriage return, or with CR LF from a program that
    // has learnt that elsewhere
    macroman_to_utf8(bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_gives_what_is_new() {
        let mut log = SerialLog::default();
        log.write(b"one\rtw");
        let first = log.read(0);
        assert_eq!(
            first,
            Read {
                text: "one\ntw".into(),
                next: 6,
                lost: 0
            }
        );
        log.write(b"o\r");
        let second = log.read(first.next);
        assert_eq!((second.text.as_str(), second.next), ("o\n", 8));
        assert_eq!(log.read(8).text, "");
        // A cursor from the future reads nothing
        assert_eq!(log.read(99).text, "");
    }

    #[test]
    fn the_oldest_bytes_are_dropped_and_said_so() {
        let mut log = SerialLog::default();
        log.write(&vec![b'a'; CAPACITY]);
        log.write(b"bcd");
        let read = log.read(0);
        assert_eq!(read.lost, 3);
        assert_eq!(read.text.len(), CAPACITY);
        assert!(read.text.ends_with("abcd"[1..].to_string().as_str()));
        assert_eq!(read.next, CAPACITY as u64 + 3);
        assert_eq!(log.read(CAPACITY as u64).text, "bcd");
    }

    #[test]
    fn clearing_keeps_the_count() {
        let mut log = SerialLog::default();
        log.write(b"abc\r");
        log.clear();
        assert_eq!(log.total(), 4);
        assert_eq!(log.read(0).text, "");
        log.write(b"x");
        assert_eq!(log.read(4).text, "x");
        // What was read before is lost to a cursor from before
        assert_eq!(log.read(0).lost, 4);
    }

    #[test]
    fn the_exit_status_is_a_line_of_its_own() {
        let mut log = SerialLog::default();
        assert_eq!(log.exit_status(), None);
        log.write(b"count=3\rEXIT 0\r");
        assert_eq!(log.exit_status(), Some(0));
        log.write(b"EXIT -2\r");
        assert_eq!(log.exit_status(), Some(-2));
        let mut log = SerialLog::default();
        log.write(b"did not EXIT 1 yet\rEXIT\rEXIT x\r");
        assert_eq!(log.exit_status(), None);
    }
}
