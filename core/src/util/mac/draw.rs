//! The text a guest draws with QuickDraw, read from the arguments of the call
//! and from the current port.

use super::{Guest, lowmem};
use crate::bus::Address;

/// `DrawChar`, `DrawString` and `DrawText`
pub const DRAW_CHAR: u16 = 0xA883;
pub const DRAW_STRING: u16 = 0xA884;
pub const DRAW_TEXT: u16 = 0xA885;

/// Offset of `pnLoc` in a GrafPort: the pen's vertical, then horizontal place
const PN_LOC: Address = 0x30;

/// What a call of a routine that draws text draws, and where
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawCall {
    pub text: Vec<u8>,
    /// The GrafPort being drawn in
    pub port: Address,
    /// The pen's place in it: horizontal, then vertical
    pub pen: (i16, i16),
}

/// Reads a call of `trap`, whose arguments are on the stack at `args` (above
/// the frame of the trap's exception). Pascal passes them in the order they
/// are written, so the last is the one on top. None if it isn't one of the
/// routines, or anything can't be read.
///
/// `read` reads a byte of memory at a logical address.
pub fn read_draw_call(
    read: impl FnMut(Address) -> Option<u8>,
    trap: u16,
    args: Address,
) -> Option<DrawCall> {
    let mut guest = Guest::new(read)?;
    let text = match trap {
        // A pointer to a Pascal string
        DRAW_STRING => {
            let string = guest.u32(args)?;
            let len = u32::from(guest.u8(string)?);
            guest.bytes(string.wrapping_add(1), len)?
        }
        // The buffer, the first byte to draw, and how many bytes
        DRAW_TEXT => {
            let count = u32::from(guest.u16(args)?);
            let first = u32::from(guest.u16(args.wrapping_add(2))?);
            let buffer = guest.u32(args.wrapping_add(4))?;
            guest.bytes(buffer.wrapping_add(first), count)?
        }
        // A character is a byte passed in the high byte of a word
        DRAW_CHAR => vec![guest.u8(args)?],
        _ => return None,
    };
    // `thePort` is the first of QuickDraw's globals, and 0(A5) points to them
    // (it is what `InitGraf` was told). The A5 is `CurrentA5`, as the trap may
    // be made from the System, which has its own in A5.
    let a5 = guest.u32(lowmem::CURRENT_A5)?;
    let globals = guest.u32(a5)?;
    let port = guest.u32(globals)?;
    if port == 0 {
        return None;
    }
    let v = guest.i16(port.wrapping_add(PN_LOC))?;
    let h = guest.i16(port.wrapping_add(PN_LOC + 2))?;
    Some(DrawCall {
        text,
        port,
        pen: (h, v),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    type Memory = HashMap<u32, u8>;

    fn put(mem: &mut Memory, addr: u32, bytes: &[u8]) {
        for (i, &b) in bytes.iter().enumerate() {
            mem.insert(addr + i as u32, b);
        }
    }

    /// 32-bit mode; the A5 world at 0x7000 pointing to QuickDraw's globals at
    /// 0x7100, whose `thePort` is the port at 0x8000, with its pen at (20, 130)
    /// (horizontal, vertical); the stack at 0x2000
    fn memory() -> Memory {
        let mut mem = HashMap::new();
        put(&mut mem, 0x0CB2, &[1]);
        put(&mut mem, 0x0904, &0x7000_u32.to_be_bytes());
        put(&mut mem, 0x7000, &0x7100_u32.to_be_bytes());
        put(&mut mem, 0x7100, &0x8000_u32.to_be_bytes());
        put(&mut mem, 0x8030, &130_i16.to_be_bytes());
        put(&mut mem, 0x8032, &20_i16.to_be_bytes());
        mem
    }

    fn call(mem: &Memory, trap: u16) -> Option<DrawCall> {
        read_draw_call(|a| mem.get(&a).copied(), trap, 0x2000)
    }

    #[test]
    fn draw_string_is_a_pointer_to_a_pascal_string() {
        let mut mem = memory();
        put(&mut mem, 0x2000, &0x3000_u32.to_be_bytes());
        put(&mut mem, 0x3000, b"\x05Hello");
        assert_eq!(
            call(&mem, DRAW_STRING),
            Some(DrawCall {
                text: b"Hello".to_vec(),
                port: 0x8000,
                pen: (20, 130)
            })
        );
    }

    #[test]
    fn draw_text_is_a_buffer_from_a_byte_for_a_count() {
        let mut mem = memory();
        // Count on top, then the first byte, then the buffer
        put(&mut mem, 0x2000, &3_u16.to_be_bytes());
        put(&mut mem, 0x2002, &2_u16.to_be_bytes());
        put(&mut mem, 0x2004, &0x3000_u32.to_be_bytes());
        put(&mut mem, 0x3000, b"abcdefgh");
        assert_eq!(call(&mem, DRAW_TEXT).unwrap().text, b"cde");
    }

    #[test]
    fn draw_char_is_the_high_byte_of_a_word() {
        let mut mem = memory();
        put(&mut mem, 0x2000, &[b'Z', 0]);
        assert_eq!(call(&mem, DRAW_CHAR).unwrap().text, b"Z");
    }

    #[test]
    fn what_cant_be_read_isnt_a_call() {
        let mut mem = memory();
        put(&mut mem, 0x2000, &0x3000_u32.to_be_bytes());
        // No string there
        assert_eq!(call(&mem, DRAW_STRING), None);
        put(&mut mem, 0x3000, b"\x02Hi");
        assert!(call(&mem, DRAW_STRING).is_some());
        // A string that runs off the end of what is there
        put(&mut mem, 0x3000, b"\x09Hi");
        assert_eq!(call(&mem, DRAW_STRING), None);
        // Not a routine that draws
        assert_eq!(call(&mem, 0xA860), None);
        // No port yet
        put(&mut mem, 0x7100, &[0; 4]);
        put(&mut mem, 0x3000, b"\x02Hi");
        assert_eq!(call(&mem, DRAW_STRING), None);
    }
}
