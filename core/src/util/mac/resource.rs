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
