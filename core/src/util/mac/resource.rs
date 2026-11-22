//! The Resource Manager's open resource maps, read from guest memory: which
//! resource a handle is.
//!
//! A control doesn't say what it is: its record has a handle to its
//! definition function, a 'CDEF' resource, and a variation code. The resource
//! map keeps the handle of every resource that is loaded, so the handle gives
//! the resource's ID.

use super::{Guest, lowmem};
use crate::bus::Address;

/// Field offsets of a resource map in memory
mod map {
    use crate::bus::Address;

    /// Handle to the map of the next open resource file
    pub const NEXT_MAP: Address = 0x10;
    /// Offset of the type list from the start of the map (word)
    pub const TYPE_LIST: Address = 0x18;
    /// A type list entry: the type, the number of resources less one, and
    /// the offset of their reference list from the start of the type list
    pub const TYPE_ENTRY_LEN: Address = 8;
    /// A reference list entry: the ID, a name offset, the attributes and
    /// data offset, then the handle of the resource if it is loaded
    pub const REF_ENTRY_LEN: Address = 12;
    pub const REF_HANDLE: Address = 8;
}

/// More open resource files than an application has: a longer chain is taken
/// for a corrupt one
const MAX_MAPS: usize = 32;
/// More resource types in a file than there are, or resources of a type
const MAX_TYPES: i32 = 1024;
const MAX_RESOURCES: i32 = 8192;

/// Of a handle, what is its address: the top byte can hold a flag, such as the
/// variation code that a control keeps in its definition function's handle
const HANDLE_ADDRESS: u32 = 0x00FF_FFFF;

/// The ID of the resource of `res_type` that `handle` is the handle of,
/// searching the open resource files from the most recently opened.
///
/// None if the maps can't be read or don't hold together. Some(None) if no
/// open map has a loaded resource of that type with that handle.
pub(super) fn resource_id<F: FnMut(Address) -> Option<u8>>(
    guest: &mut Guest<F>,
    res_type: &[u8; 4],
    handle: Address,
) -> Option<Option<i16>> {
    let wanted = handle & HANDLE_ADDRESS;
    if wanted == 0 {
        return Some(None);
    }

    let mut map_handle = guest.ptr(lowmem::TOP_MAP_HNDL)?;
    let mut maps = 0;
    while map_handle != 0 {
        if maps == MAX_MAPS {
            return None;
        }
        maps += 1;

        let base = guest.deref(map_handle)?;
        let types = base.wrapping_add(guest.u16(base.wrapping_add(map::TYPE_LIST))?.into());
        // The number of types less one
        let type_count = i32::from(guest.i16(types)?) + 1;
        if !(0..=MAX_TYPES).contains(&type_count) {
            return None;
        }
        for t in 0..type_count as Address {
            let entry = types.wrapping_add(2).wrapping_add(t * map::TYPE_ENTRY_LEN);
            if guest.bytes(entry, 4)? != res_type {
                continue;
            }
            let count = i32::from(guest.i16(entry.wrapping_add(4))?) + 1;
            if !(0..=MAX_RESOURCES).contains(&count) {
                return None;
            }
            let refs = types.wrapping_add(guest.u16(entry.wrapping_add(6))?.into());
            for r in 0..count as Address {
                let reference = refs.wrapping_add(r * map::REF_ENTRY_LEN);
                let loaded = guest.u32(reference.wrapping_add(map::REF_HANDLE))?;
                if loaded & HANDLE_ADDRESS == wanted {
                    return Some(Some(guest.i16(reference)?));
                }
            }
        }
        map_handle = guest.ptr(base.wrapping_add(map::NEXT_MAP))?;
    }
    Some(None)
}

/// The resources of `res_type` that the open file searched first has, as
/// their IDs and handles, where a handle is 0 for a resource that isn't
/// loaded. The files are searched from the most recently opened, which is the
/// application's own, so a type it has isn't the System file's.
///
/// None if the maps can't be read or don't hold together. Empty if no open
/// file has the type.
pub(super) fn resources_of_type<F: FnMut(Address) -> Option<u8>>(
    guest: &mut Guest<F>,
    res_type: &[u8; 4],
) -> Option<Vec<(i16, Address)>> {
    let mut map_handle = guest.ptr(lowmem::TOP_MAP_HNDL)?;
    let mut maps = 0;
    while map_handle != 0 {
        if maps == MAX_MAPS {
            return None;
        }
        maps += 1;

        let base = guest.deref(map_handle)?;
        let types = base.wrapping_add(guest.u16(base.wrapping_add(map::TYPE_LIST))?.into());
        let type_count = i32::from(guest.i16(types)?) + 1;
        if !(0..=MAX_TYPES).contains(&type_count) {
            return None;
        }
        for t in 0..type_count as Address {
            let entry = types.wrapping_add(2).wrapping_add(t * map::TYPE_ENTRY_LEN);
            if guest.bytes(entry, 4)? != res_type {
                continue;
            }
            let count = i32::from(guest.i16(entry.wrapping_add(4))?) + 1;
            if !(0..=MAX_RESOURCES).contains(&count) {
                return None;
            }
            let refs = types.wrapping_add(guest.u16(entry.wrapping_add(6))?.into());
            let mut found = Vec::with_capacity(count as usize);
            for r in 0..count as Address {
                let reference = refs.wrapping_add(r * map::REF_ENTRY_LEN);
                let handle = guest.u32(reference.wrapping_add(map::REF_HANDLE))?;
                found.push((guest.i16(reference)?, handle & HANDLE_ADDRESS));
            }
            return Some(found);
        }
        map_handle = guest.ptr(base.wrapping_add(map::NEXT_MAP))?;
    }
    Some(vec![])
}

/// A CODE segment of the running application: where its code is, if it is in
/// memory
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeSegment {
    /// The ID of the 'CODE' resource: the segment's number
    pub id: i16,
    /// The address of its first instruction, which is after the resource's own
    /// header ([`code_header_len`]). None if it isn't loaded, or has been
    /// purged.
    pub start: Option<Address>,
    /// The bytes of code from there
    pub size: Option<u32>,
}

/// The CODE segments of the current application, which is the one whose
/// resource file is searched first. Read when it is the one that is running,
/// or the maps are another process's: see `ReadAtNextRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeSegments {
    /// As for [`super::WindowList::application`]
    pub application: Option<String>,
    pub segments: Vec<CodeSegment>,
    /// `CurrentA5`, the application's A5 world, which its global variables
    /// are below. The current application's, as the segments are.
    pub a5: Option<Address>,
}

/// The size of the header of a 'CODE' resource, what the Segment Loader keeps
/// ahead of the code, from its first word: a near-model segment has 4 bytes
/// (the first is where its entries are in the jump table), and a far-model
/// one, which Retro68 makes for the segments after the first, has 0x28, and
/// starts with `$FFFF`.
const fn code_header_len(first_word: u16) -> Address {
    if first_word == 0xFFFF { 0x28 } else { 4 }
}

/// Reads the application's CODE segments. `read` reads a byte of memory at a
/// logical address. None if the resource maps can't be read.
pub fn read_code_segments(read: impl FnMut(Address) -> Option<u8>) -> Option<CodeSegments> {
    let mut guest = Guest::new(read)?;
    let application = guest.application()?;
    let segments = resources_of_type(&mut guest, b"CODE")?
        .into_iter()
        .map(|(id, handle)| {
            let block = (handle != 0).then(|| guest.deref(handle)).flatten();
            // Where the code starts: a block whose header can't be read has
            // no address, not a guessed one
            let header = block.and_then(|b| guest.u16(b)).map(code_header_len);
            CodeSegment {
                id,
                start: block.zip(header).map(|(b, header)| b.wrapping_add(header)),
                size: header
                    .and_then(|header| guest.handle_size(handle).map(|s| s.saturating_sub(header))),
            }
        })
        .collect();
    let a5 = guest.ptr(lowmem::CURRENT_A5).filter(|&a5| a5 != 0);
    Some(CodeSegments {
        application,
        segments,
        a5,
    })
}

/// Resource maps built in memory, for tests
#[cfg(test)]
pub(super) mod fixtures {
    use std::collections::HashMap;

    /// The resources of one type in a map: type, then (ID, handle) of each
    pub type Types<'a> = &'a [(&'a [u8; 4], &'a [(i16, u32)])];

    fn put(mem: &mut HashMap<u32, u8>, addr: u32, bytes: &[u8]) {
        for (i, &b) in bytes.iter().enumerate() {
            mem.insert(addr + i as u32, b);
        }
    }

    /// A resource map for the handle `handle`, at `base`, linked to the map
    /// of handle `next` (0 for none), with these resources
    pub fn put_map(mem: &mut HashMap<u32, u8>, handle: u32, base: u32, next: u32, types: Types) {
        put(mem, handle, &base.to_be_bytes());

        let mut map = vec![0u8; 28];
        map[0x10..0x14].copy_from_slice(&next.to_be_bytes());
        map[0x18..0x1A].copy_from_slice(&28u16.to_be_bytes());
        // The type list: the count less one, the entries, then the reference
        // lists
        let mut list = ((types.len() as i16) - 1).to_be_bytes().to_vec();
        let mut refs = Vec::new();
        let refs_start = 2 + 8 * types.len();
        for (res_type, resources) in types {
            list.extend_from_slice(*res_type);
            list.extend_from_slice(&((resources.len() as i16) - 1).to_be_bytes());
            list.extend_from_slice(&((refs_start + refs.len()) as u16).to_be_bytes());
            for (id, resource_handle) in *resources {
                refs.extend_from_slice(&id.to_be_bytes());
                refs.extend_from_slice(&[0xFF, 0xFF, 0, 0, 0, 0]);
                refs.extend_from_slice(&resource_handle.to_be_bytes());
            }
        }
        map.extend_from_slice(&list);
        map.extend_from_slice(&refs);
        put(mem, base, &map);
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::put_map;
    use super::*;
    use std::collections::HashMap;

    type Memory = HashMap<u32, u8>;

    /// 24-bit mode, and the top map's handle in the low-memory global
    fn memory(top: u32) -> Memory {
        let mut mem = HashMap::new();
        mem.insert(0x0CB2, 0);
        for (i, b) in top.to_be_bytes().iter().enumerate() {
            mem.insert(lowmem::TOP_MAP_HNDL + i as u32, *b);
        }
        mem
    }

    fn id(mem: &Memory, res_type: &[u8; 4], handle: u32) -> Option<Option<i16>> {
        let mut guest = Guest::new(|addr| mem.get(&addr).copied()).unwrap();
        resource_id(&mut guest, res_type, handle)
    }

    #[test]
    fn finds_the_id_from_the_handle() {
        let mut mem = memory(0x1000);
        put_map(
            &mut mem,
            0x1000,
            0x2000,
            0,
            &[
                (b"MENU", &[(1, 0x5000)]),
                (b"CDEF", &[(0, 0x6000), (1, 0x6100), (63, 0x6200)]),
            ],
        );
        assert_eq!(id(&mem, b"CDEF", 0x6000), Some(Some(0)));
        assert_eq!(id(&mem, b"CDEF", 0x6100), Some(Some(1)));
        assert_eq!(id(&mem, b"CDEF", 0x6200), Some(Some(63)));
    }

    #[test]
    fn only_the_type_asked_for() {
        let mut mem = memory(0x1000);
        put_map(&mut mem, 0x1000, 0x2000, 0, &[(b"MENU", &[(7, 0x5000)])]);
        assert_eq!(id(&mem, b"CDEF", 0x5000), Some(None));
        assert_eq!(id(&mem, b"MENU", 0x5000), Some(Some(7)));
    }

    #[test]
    fn the_variation_code_in_the_handles_top_byte_is_ignored() {
        let mut mem = memory(0x1000);
        put_map(&mut mem, 0x1000, 0x2000, 0, &[(b"CDEF", &[(0, 0x6000)])]);
        assert_eq!(id(&mem, b"CDEF", 0x0200_6000), Some(Some(0)));
    }

    #[test]
    fn searches_every_open_file() {
        let mut mem = memory(0x1000);
        put_map(
            &mut mem,
            0x1000,
            0x2000,
            0x1010,
            &[(b"CDEF", &[(5, 0x6000)])],
        );
        put_map(&mut mem, 0x1010, 0x3000, 0, &[(b"CDEF", &[(1, 0x6100)])]);
        assert_eq!(id(&mem, b"CDEF", 0x6000), Some(Some(5)));
        assert_eq!(id(&mem, b"CDEF", 0x6100), Some(Some(1)));
        assert_eq!(id(&mem, b"CDEF", 0x6300), Some(None));
    }

    #[test]
    fn nil_handle_and_no_maps() {
        let mem = memory(0);
        assert_eq!(id(&mem, b"CDEF", 0x6000), Some(None));
        assert_eq!(id(&memory(0x1000), b"CDEF", 0), Some(None));
    }

    /// The name of the current application, as the guest keeps it
    fn with_application(mem: &mut Memory, name: &str) {
        mem.insert(0x0910, name.len() as u8);
        for (i, b) in name.bytes().enumerate() {
            mem.insert(0x0911 + i as u32, b);
        }
    }

    /// A relocatable block of `size` bytes at `block`, which `handle` points to
    /// (24-bit mode: a header of 8 bytes in front, flags in the master pointer),
    /// that starts with the word `first`
    fn put_block(mem: &mut Memory, handle: u32, block: u32, size: u32, first: u16) {
        for (i, b) in first.to_be_bytes().iter().enumerate() {
            mem.insert(block + i as u32, *b);
        }
        let physical = (8 + size + 3) & !3;
        let correction = physical - 8 - size;
        let header = ((0x40 | correction) << 24) | physical;
        for (i, b) in header.to_be_bytes().iter().enumerate() {
            mem.insert(block - 8 + i as u32, *b);
        }
        for (i, b) in (0x8000_0000 | block).to_be_bytes().iter().enumerate() {
            mem.insert(handle + i as u32, *b);
        }
    }

    fn segments(mem: &Memory) -> Option<CodeSegments> {
        read_code_segments(|addr| mem.get(&addr).copied())
    }

    #[test]
    fn code_segments_start_after_the_resources_header_whichever_it_is() {
        let mut mem = memory(0x1000);
        with_application(&mut mem, "LoopTest");
        for (i, b) in 0x5000u32.to_be_bytes().iter().enumerate() {
            mem.insert(0x0904 + i as u32, *b);
        }
        put_map(
            &mut mem,
            0x1000,
            0x2000,
            0,
            &[(b"CODE", &[(1, 0x6000), (2, 0x6100)])],
        );
        put_block(&mut mem, 0x6000, 0x8008, 0x100, 0);
        put_block(&mut mem, 0x6100, 0x9008, 0x40, 0xFFFF);
        assert_eq!(
            segments(&mem),
            Some(CodeSegments {
                application: Some("LoopTest".to_string()),
                segments: vec![
                    CodeSegment {
                        id: 1,
                        start: Some(0x800C),
                        size: Some(0xFC)
                    },
                    // A far-model segment, which starts with $FFFF, has a header
                    // of 0x28 bytes
                    CodeSegment {
                        id: 2,
                        start: Some(0x9008 + 0x28),
                        size: Some(0x40 - 0x28)
                    },
                ],
                a5: Some(0x5000),
            })
        );
    }

    #[test]
    fn a_block_whose_header_cant_be_read_has_no_address() {
        let mut mem = memory(0x1000);
        with_application(&mut mem, "LoopTest");
        put_map(&mut mem, 0x1000, 0x2000, 0, &[(b"CODE", &[(1, 0x6000)])]);
        put_block(&mut mem, 0x6000, 0x8008, 0x100, 0);
        // The block is where the guest has no memory
        for i in 0..2 {
            mem.remove(&(0x8008 + i));
        }
        let found = segments(&mem).unwrap().segments;
        assert_eq!((found[0].start, found[0].size), (None, None));
    }

    #[test]
    fn a_segment_that_isnt_loaded_or_was_purged_has_no_address() {
        let mut mem = memory(0x1000);
        with_application(&mut mem, "LoopTest");
        // 3 isn't loaded: no handle. 4 has one, whose block was purged: its
        // master pointer is nil
        put_map(
            &mut mem,
            0x1000,
            0x2000,
            0,
            &[(b"CODE", &[(1, 0x6000), (3, 0), (4, 0x6200)])],
        );
        put_block(&mut mem, 0x6000, 0x8008, 0x100, 0);
        for i in 0..4 {
            mem.insert(0x6200 + i, 0);
        }
        let found = segments(&mem).unwrap().segments;
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].start, Some(0x800C));
        assert_eq!(
            (found[1].id, found[1].start, found[1].size),
            (3, None, None)
        );
        assert_eq!(
            (found[2].id, found[2].start, found[2].size),
            (4, None, None)
        );
    }

    #[test]
    fn only_the_applications_own_file_has_its_segments() {
        let mut mem = memory(0x1000);
        with_application(&mut mem, "LoopTest");
        // The application's file first, the System file after it, which has CODE too
        put_map(
            &mut mem,
            0x1000,
            0x2000,
            0x1010,
            &[(b"CODE", &[(1, 0x6000)])],
        );
        put_map(&mut mem, 0x1010, 0x3000, 0, &[(b"CODE", &[(9, 0x6100)])]);
        put_block(&mut mem, 0x6000, 0x8008, 0x100, 0);
        put_block(&mut mem, 0x6100, 0x9008, 0x100, 0);
        let found = segments(&mem).unwrap().segments;
        assert_eq!(found.iter().map(|s| s.id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn no_code_in_any_file_is_no_segments() {
        let mut mem = memory(0x1000);
        with_application(&mut mem, "Finder");
        put_map(&mut mem, 0x1000, 0x2000, 0, &[(b"MENU", &[(1, 0x6000)])]);
        assert_eq!(segments(&mem).unwrap().segments, vec![]);
        // And maps that can't be read aren't taken for none
        assert_eq!(segments(&memory(0x1000)), None);
    }

    #[test]
    fn maps_that_dont_hold_together() {
        // A chain that goes round
        let mut mem = memory(0x1000);
        put_map(
            &mut mem,
            0x1000,
            0x2000,
            0x1000,
            &[(b"MENU", &[(1, 0x5000)])],
        );
        assert_eq!(id(&mem, b"CDEF", 0x6000), None);
        // A map that can't be read
        let mem = memory(0x1000);
        assert_eq!(id(&mem, b"CDEF", 0x6000), None);
    }
}
