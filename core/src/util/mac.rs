//! Macintosh helpers: text encoding, and reading Toolbox data structures
//! from guest memory.

use crate::bus::Address;

use std::collections::HashMap;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

/// Converts a MacRoman-encoded byte slice to a UTF-8 string.
pub fn macroman_to_utf8(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| match byte {
            0x0D => '\n',
            0x00..=0x7F => byte as char,
            _ => MACROMAN_HIGH[(byte - 0x80) as usize],
        })
        .collect()
}

mod draw;
mod events;
mod menu;
mod resource;
pub mod traps;
mod window;

pub use draw::{DRAW_CHAR, DRAW_STRING, DRAW_TEXT, DrawCall, read_draw_call};
pub use events::{EventState, in_application_code, read_application, read_event_state};
pub use menu::{Menu, MenuBar, MenuItem, SystemMenu, read_menu_bar};
pub use resource::{CodeSegment, CodeSegments, read_code_segments};
pub use window::{
    Control, ControlHilite, ControlKind, Dialog, DialogItem, DialogItemKind, Window, WindowKind,
    WindowList, read_window_list,
};

/// Low-memory globals of the Classic Mac OS
mod lowmem {
    use crate::bus::Address;

    /// The Event Manager's event queue header
    pub const EVENT_QUEUE: Address = 0x014A;
    /// The start of the current application's heap zone (pointer): its code is
    /// in the heap
    pub const APPL_ZONE: Address = 0x02AA;
    /// The base of the current application's stack (pointer): the top of its
    /// partition, below its A5 world
    pub const CUR_STACK_BASE: Address = 0x0908;
    /// The current application's A5 world (pointer): its globals are just
    /// below it
    pub const CURRENT_A5: Address = 0x0904;
    /// Name of the current application (Str31)
    pub const CUR_AP_NAME: Address = 0x0910;
    /// Size of the scrap (long)
    pub const SCRAP_SIZE: Address = 0x0960;
    /// Handle to the scrap
    pub const SCRAP_HANDLE: Address = 0x0964;
    /// Scrap state (word): negative when the scrap is on disk
    pub const SCRAP_STATE: Address = 0x096A;
    /// Pointer to the frontmost window
    pub const WINDOW_LIST: Address = 0x09D6;
    /// Handle to the resource map of the most recently opened resource file;
    /// each map links to the next
    pub const TOP_MAP_HNDL: Address = 0x0A50;
    /// Handle to the desktop region: all screens, less the menu bar
    pub const GRAY_RGN: Address = 0x09EE;
    /// Handle to the menu list
    pub const MENU_LIST: Address = 0x0A1C;
    /// The Dialog Manager's four parameter strings, set by `ParamText`: a
    /// handle to a Pascal string each
    pub const DA_STRINGS: Address = 0x0AA0;
    /// The menu and item the mouse was last on while a menu was pulled down
    /// (two words)
    pub const MENU_DISABLE: Address = 0x0B54;
    /// Handle to the menu bar definition's state: the menus pulled down
    pub const MB_SAVE_LOC: Address = 0x0B5C;
    /// Height of the menu bar (word)
    pub const MBAR_HEIGHT: Address = 0x0BAA;
    /// Current address mode (byte): zero for 24-bit
    pub const MMU32BIT: Address = 0x0CB2;
}

/// Guest memory, read as the Toolbox lays it out: big-endian values, and
/// pointers and handles in the current address mode.
struct Guest<F> {
    read: F,
    address_mask: Address,
}

impl<F: FnMut(Address) -> Option<u8>> Guest<F> {
    /// `read` reads a byte of memory at a logical address
    fn new(mut read: F) -> Option<Self> {
        // In 24-bit mode the top byte of a pointer is ignored, and the Memory
        // Manager keeps a handle's flags in its master pointer's.
        let address_mask = if read(lowmem::MMU32BIT)? == 0 {
            0x00FF_FFFF
        } else {
            Address::MAX
        };
        Some(Self { read, address_mask })
    }

    fn u8(&mut self, addr: Address) -> Option<u8> {
        (self.read)(addr)
    }

    fn u16(&mut self, addr: Address) -> Option<u16> {
        Some(u16::from_be_bytes([
            self.u8(addr)?,
            self.u8(addr.wrapping_add(1))?,
        ]))
    }

    fn i16(&mut self, addr: Address) -> Option<i16> {
        self.u16(addr).map(|v| v as i16)
    }

    fn u32(&mut self, addr: Address) -> Option<u32> {
        Some((u32::from(self.u16(addr)?) << 16) | u32::from(self.u16(addr.wrapping_add(2))?))
    }

    fn bytes(&mut self, addr: Address, len: u32) -> Option<Vec<u8>> {
        (0..len).map(|i| self.u8(addr.wrapping_add(i))).collect()
    }

    /// The pointer or handle stored at `addr`
    fn ptr(&mut self, addr: Address) -> Option<Address> {
        Some(self.u32(addr)? & self.address_mask)
    }

    /// What `handle` points to. None for a nil handle or a purged block.
    fn deref(&mut self, handle: Address) -> Option<Address> {
        if handle == 0 {
            return None;
        }
        Some(self.ptr(handle)?).filter(|&p| p != 0)
    }

    /// Whether the guest runs in 32-bit mode, with 32-bit heap zones
    fn is_32_bit(&self) -> bool {
        self.address_mask == Address::MAX
    }

    /// The logical size of the relocatable block `handle` refers to, from the
    /// Memory Manager's header in front of the block
    fn handle_size(&mut self, handle: Address) -> Option<u32> {
        let block = self.deref(handle)?;
        let (header_len, physical, correction) = if self.is_32_bit() {
            // Tag, flags, reserved, size correction; physical size; relative
            // handle
            let header = block.wrapping_sub(12);
            let correction = self.u8(header.wrapping_add(3))?;
            (12, self.u32(header.wrapping_add(4))?, u32::from(correction))
        } else {
            // Tag and size correction, then the physical size in 24 bits;
            // relative handle
            let first = self.u32(block.wrapping_sub(8))?;
            (8, first & 0x00FF_FFFF, (first >> 24) & 0x0F)
        };
        physical.checked_sub(header_len + correction)
    }

    /// The bytes of the relocatable block `handle` refers to, if it is no
    /// larger than `max_len`
    fn handle_bytes(&mut self, handle: Address, max_len: u32) -> Option<Vec<u8>> {
        let len = self.handle_size(handle).filter(|&len| len <= max_len)?;
        let block = self.deref(handle)?;
        self.bytes(block, len)
    }

    /// The name of the current application, whose low-memory globals these
    /// are: None before the first application has one, as while the system
    /// starts up. Without the NULs that a desk accessory's name starts with,
    /// as the Apple menu marks them.
    fn application(&mut self) -> Option<Option<String>> {
        // A Str31: a longer one isn't set yet
        Some(match self.u8(lowmem::CUR_AP_NAME)? {
            ..=31 => {
                let name = self.pstring(lowmem::CUR_AP_NAME)?;
                Some(name.trim_start_matches('\0').to_owned())
            }
            _ => None,
        })
    }

    /// The Dialog Manager's parameter string `n` (0 to 3), which `ParamText`
    /// sets: empty if it never has. None if it can't be read.
    fn param_text(&mut self, n: u32) -> Option<String> {
        match self.ptr(lowmem::DA_STRINGS.wrapping_add(4 * n))? {
            0 => Some(String::new()),
            handle => self.deref(handle).and_then(|s| self.pstring(s)),
        }
    }

    /// A Pascal string
    fn pstring(&mut self, addr: Address) -> Option<String> {
        let len = self.u8(addr)?;
        Some(macroman_to_utf8(
            &self.bytes(addr.wrapping_add(1), len.into())?,
        ))
    }

    fn rect(&mut self, addr: Address) -> Option<Rect> {
        Some(Rect {
            top: self.i16(addr)?,
            left: self.i16(addr.wrapping_add(2))?,
            bottom: self.i16(addr.wrapping_add(4))?,
            right: self.i16(addr.wrapping_add(6))?,
        })
    }

    /// The bounding box of the region whose handle is stored at `addr`: None
    /// if it can't be read, Some(None) for a nil handle.
    fn region_bounds(&mut self, addr: Address) -> Option<Option<Rect>> {
        match self.ptr(addr)? {
            0 => Some(None),
            // rgnSize (word), then rgnBBox
            handle => self
                .deref(handle)
                .and_then(|r| self.rect(r.wrapping_add(2)))
                .map(Some),
        }
    }
}

/// Reads the TEXT scrap of the Classic Mac OS Scrap Manager.
///
/// `read` reads a byte of memory at a logical address. Returns `None` if the
/// scrap is not in memory, empty, or contains no TEXT entry, or if it can't be
/// read.
pub fn read_scrap_text(read: impl FnMut(Address) -> Option<u8>) -> Option<String> {
    let mut guest = Guest::new(read)?;

    if guest.u16(lowmem::SCRAP_STATE)? & 0x8000 != 0 {
        return None;
    }

    let scrap_size = guest.u32(lowmem::SCRAP_SIZE)?;
    if scrap_size == 0 || scrap_size > 1024 * 1024 {
        return None;
    }

    let handle = guest.ptr(lowmem::SCRAP_HANDLE)?;
    let scrap = guest.deref(handle)?;

    // Walk scrap entries looking for 'TEXT'
    let mut offset = 0;
    while offset + 8 <= scrap_size {
        let addr = scrap.wrapping_add(offset);
        let type_code = guest.u32(addr)?;
        let data_len = guest.u32(addr.wrapping_add(4))?;
        if data_len > scrap_size - offset - 8 {
            return None;
        }

        if type_code == u32::from_be_bytes(*b"TEXT") {
            let text = guest.bytes(addr.wrapping_add(8), data_len)?;
            return Some(macroman_to_utf8(&text));
        }

        // Next entry: 4 (type) + 4 (length) + data padded to even
        offset += 8 + ((data_len + 1) & !1);
    }
    None
}

/// A QuickDraw rectangle
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub top: i16,
    pub left: i16,
    pub bottom: i16,
    pub right: i16,
}

/// Converts a UTF-8 string into MacRoman bytes, replacing unsupported
/// characters with `?`.
pub fn utf8_to_macroman(text: &str) -> Vec<u8> {
    let reverse_map = macroman_reverse_map();
    text.nfc()
        .map(|ch| match ch {
            '\n' => 0x0D,
            '\0'..='\u{7F}' => ch as u8,
            _ => reverse_map.get(&ch).copied().unwrap_or(b'?'),
        })
        .collect()
}

fn macroman_reverse_map() -> &'static HashMap<char, u8> {
    static REVERSE_MAP: OnceLock<HashMap<char, u8>> = OnceLock::new();
    REVERSE_MAP.get_or_init(|| {
        MACROMAN_HIGH
            .iter()
            .enumerate()
            .map(|(idx, ch)| (*ch, idx as u8 + 0x80))
            .collect()
    })
}

#[rustfmt::skip]
const MACROMAN_HIGH: [char; 128] = [
    '\u{00C4}', '\u{00C5}', '\u{00C7}', '\u{00C9}', '\u{00D1}', '\u{00D6}', '\u{00DC}', '\u{00E1}',
    '\u{00E0}', '\u{00E2}', '\u{00E4}', '\u{00E3}', '\u{00E5}', '\u{00E7}', '\u{00E9}', '\u{00E8}',
    '\u{00EA}', '\u{00EB}', '\u{00ED}', '\u{00EC}', '\u{00EE}', '\u{00EF}', '\u{00F1}', '\u{00F3}',
    '\u{00F2}', '\u{00F4}', '\u{00F6}', '\u{00F5}', '\u{00FA}', '\u{00F9}', '\u{00FB}', '\u{00FC}',
    '\u{2020}', '\u{00B0}', '\u{00A2}', '\u{00A3}', '\u{00A7}', '\u{2022}', '\u{00B6}', '\u{00DF}',
    '\u{00AE}', '\u{00A9}', '\u{2122}', '\u{00B4}', '\u{00A8}', '\u{2260}', '\u{00C6}', '\u{00D8}',
    '\u{221E}', '\u{00B1}', '\u{2264}', '\u{2265}', '\u{00A5}', '\u{00B5}', '\u{2202}', '\u{2211}',
    '\u{220F}', '\u{03C0}', '\u{222B}', '\u{00AA}', '\u{00BA}', '\u{03A9}', '\u{00E6}', '\u{00F8}',
    '\u{00BF}', '\u{00A1}', '\u{00AC}', '\u{221A}', '\u{0192}', '\u{2248}', '\u{2206}', '\u{00AB}',
    '\u{00BB}', '\u{2026}', '\u{00A0}', '\u{00C0}', '\u{00C3}', '\u{00D5}', '\u{0152}', '\u{0153}',
    '\u{2013}', '\u{2014}', '\u{201C}', '\u{201D}', '\u{2018}', '\u{2019}', '\u{00F7}', '\u{25CA}',
    '\u{00FF}', '\u{0178}', '\u{2044}', '\u{20AC}', '\u{2039}', '\u{203A}', '\u{FB01}', '\u{FB02}',
    '\u{2021}', '\u{00B7}', '\u{201A}', '\u{201E}', '\u{2030}', '\u{00C2}', '\u{00CA}', '\u{00C1}',
    '\u{00CB}', '\u{00C8}', '\u{00CD}', '\u{00CE}', '\u{00CF}', '\u{00CC}', '\u{00D3}', '\u{00D4}',
    '\u{F8FF}', '\u{00D2}', '\u{00DA}', '\u{00DB}', '\u{00D9}', '\u{0131}', '\u{02C6}', '\u{02DC}',
    '\u{00AF}', '\u{02D8}', '\u{02D9}', '\u{02DA}', '\u{00B8}', '\u{02DD}', '\u{02DB}', '\u{02C7}',
];

#[cfg(test)]
mod scrap_tests {
    use super::read_scrap_text;
    use std::collections::HashMap;

    fn put(mem: &mut HashMap<u32, u8>, addr: u32, bytes: &[u8]) {
        for (i, &b) in bytes.iter().enumerate() {
            mem.insert(addr + i as u32, b);
        }
    }

    /// Memory with a scrap of a PICT entry of 3 bytes and a TEXT entry
    fn memory() -> HashMap<u32, u8> {
        let mut mem = HashMap::new();
        put(&mut mem, 0x0CB2, &[1]);
        put(&mut mem, 0x0960, &[0, 0, 0, 25]);
        put(&mut mem, 0x0964, &0x1000_u32.to_be_bytes());
        put(&mut mem, 0x096A, &[0, 0, 0, 0]);
        put(&mut mem, 0x1000, &0x2000_u32.to_be_bytes());
        put(&mut mem, 0x2000, b"PICT\0\0\0\x03abc\0");
        put(&mut mem, 0x200C, b"TEXT\0\0\0\x05Hel\rx");
        mem
    }

    fn scrap(mem: &HashMap<u32, u8>) -> Option<String> {
        read_scrap_text(|addr| mem.get(&addr).copied())
    }

    #[test]
    fn finds_the_text_entry() {
        assert_eq!(scrap(&memory()).as_deref(), Some("Hel\nx"));
    }

    #[test]
    fn scrap_on_disk() {
        let mut mem = memory();
        put(&mut mem, 0x096A, &[0xFF, 0xFF]);
        assert_eq!(scrap(&mem), None);
    }

    #[test]
    fn unreadable_text() {
        let mut mem = memory();
        mem.remove(&0x2015);
        assert_eq!(scrap(&mem), None);
    }

    #[test]
    fn no_text_entry() {
        let mut mem = memory();
        put(&mut mem, 0x200C, b"STYL");
        assert_eq!(scrap(&mem), None);
    }
}
