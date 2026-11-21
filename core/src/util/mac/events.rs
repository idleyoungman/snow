//! Whether the guest has events to handle: the Event Manager's queue, and the
//! windows the Window Manager has to update, read from guest memory.

use super::window::window_record;
use super::{Guest, lowmem};
use crate::bus::Address;

/// What the guest has to handle, short of new input
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventState {
    /// As for [`super::WindowList::application`]
    pub application: Option<String>,
    /// Events posted and not yet taken
    pub queued: usize,
    /// Visible windows of the current application with a part to redraw,
    /// which the Event Manager reports as update events
    pub windows_to_update: usize,
}

impl EventState {
    /// Whether there is nothing to handle: an application asking for an event
    /// now gets a null event
    pub const fn is_idle(&self) -> bool {
        self.queued == 0 && self.windows_to_update == 0
    }
}

/// Field offsets of the event queue header, and of its entries
mod event_queue {
    use crate::bus::Address;

    /// qHead of the queue header
    pub const Q_HEAD: Address = 0x02;
    /// qLink of an entry
    pub const Q_LINK: Address = 0x00;
}

/// More events than the queue holds: a longer one is taken for a corrupt one
const MAX_QUEUED: usize = 256;
/// As for [`MAX_QUEUED`], for windows
const MAX_WINDOWS: usize = 256;

/// Reads the name of the current application: at an event request, the one asking.
///
/// Unlike [`read_event_state`] this doesn't depend on the queue or the window
/// list holding together, so it names the requester when they don't.
///
/// `read` is as for [`read_event_state`]. Returns `None` if the name can't be
/// read, and `Some(None)` before the first application has set one.
pub fn read_application(read: impl FnMut(Address) -> Option<u8>) -> Option<Option<String>> {
    Guest::new(read)?.application()
}

/// Reads what the guest has to handle: the events in the queue, and the
/// windows to update.
///
/// `read` reads a byte of memory at a logical address. Returns `None` if the
/// queue or the window list can't be read, or doesn't hold together.
pub fn read_event_state(read: impl FnMut(Address) -> Option<u8>) -> Option<EventState> {
    let mut guest = Guest::new(read)?;
    let application = guest.application()?;

    let mut queued = 0;
    let mut entry = guest.ptr(lowmem::EVENT_QUEUE.wrapping_add(event_queue::Q_HEAD))?;
    while entry != 0 {
        if queued == MAX_QUEUED {
            return None;
        }
        queued += 1;
        entry = guest.ptr(entry.wrapping_add(event_queue::Q_LINK))?;
    }

    let mut windows = 0;
    let mut windows_to_update = 0;
    let mut window = guest.ptr(lowmem::WINDOW_LIST)?;
    while window != 0 {
        if window & 1 != 0 || windows == MAX_WINDOWS {
            return None;
        }
        windows += 1;
        let visible = guest.u8(window.wrapping_add(window_record::VISIBLE))? != 0;
        let update = guest.region_bounds(window.wrapping_add(window_record::UPDATE_RGN))?;
        if visible && update.is_some_and(|r| r.top < r.bottom && r.left < r.right) {
            windows_to_update += 1;
        }
        window = guest.ptr(window.wrapping_add(window_record::NEXT_WINDOW))?;
    }

    Some(EventState {
        application,
        queued,
        windows_to_update,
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

    fn put_long(mem: &mut Memory, addr: u32, value: u32) {
        put(mem, addr, &value.to_be_bytes());
    }

    /// 32-bit mode, an empty queue, and two visible windows, the back one
    /// with an empty update region
    fn memory() -> Memory {
        let mut mem = HashMap::new();
        put(&mut mem, 0x0CB2, &[1]);
        put(&mut mem, 0x0910, b"\x06Finder");
        put_long(&mut mem, 0x014C, 0);
        put_long(&mut mem, 0x09D6, 0x3000);
        for (window, next, update) in [(0x3000, 0x3100, 0x1000), (0x3100, 0, 0x1004)] {
            put(&mut mem, window, &[0; 0x9C]);
            put(&mut mem, window + 0x6E, &[0xFF]);
            put_long(&mut mem, window + 0x7A, update);
            put_long(&mut mem, window + 0x90, next);
        }
        // Empty regions
        put_long(&mut mem, 0x1000, 0x2000);
        put_long(&mut mem, 0x1004, 0x2000);
        put(&mut mem, 0x2000, &[0, 10, 0, 0, 0, 0, 0, 0, 0, 0]);
        mem
    }

    fn state(mem: &Memory) -> Option<EventState> {
        read_event_state(|addr| mem.get(&addr).copied())
    }

    #[test]
    fn application_without_the_queue() {
        let mut mem = memory();
        // A corrupt queue: an entry that links to itself
        put_long(&mut mem, 0x014C, 0x4000);
        put_long(&mut mem, 0x4000, 0x4000);
        assert_eq!(state(&mem), None);
        assert_eq!(
            read_application(|addr| mem.get(&addr).copied()),
            Some(Some("Finder".to_string()))
        );
    }

    #[test]
    fn desk_accessory_name() {
        let mut mem = memory();
        put(&mut mem, 0x0910, b"\x0B\0Calculator");
        assert_eq!(
            state(&mem).unwrap().application.as_deref(),
            Some("Calculator")
        );
    }

    #[test]
    fn idle() {
        let state = state(&memory()).unwrap();
        assert_eq!(
            state,
            EventState {
                application: Some("Finder".to_string()),
                queued: 0,
                windows_to_update: 0
            }
        );
        assert!(state.is_idle());
    }

    #[test]
    fn queued_events() {
        let mut mem = memory();
        put_long(&mut mem, 0x014C, 0x4000);
        put_long(&mut mem, 0x4000, 0x4100);
        put_long(&mut mem, 0x4100, 0);
        let state = state(&mem).unwrap();
        assert_eq!(state.queued, 2);
        assert!(!state.is_idle());
    }

    #[test]
    fn window_to_update() {
        let mut mem = memory();
        put_long(&mut mem, 0x1004, 0x2100);
        put(&mut mem, 0x2100, &[0, 10, 0, 20, 0, 30, 0, 40, 0, 50]);
        let state = state(&mem).unwrap();
        assert_eq!(state.windows_to_update, 1);
        assert!(!state.is_idle());
    }

    #[test]
    fn invisible_window_to_update() {
        let mut mem = memory();
        put_long(&mut mem, 0x1004, 0x2100);
        put(&mut mem, 0x2100, &[0, 10, 0, 20, 0, 30, 0, 40, 0, 50]);
        put(&mut mem, 0x316E, &[0]);
        assert!(state(&mem).unwrap().is_idle());
    }

    #[test]
    fn queue_cycle() {
        let mut mem = memory();
        put_long(&mut mem, 0x014C, 0x4000);
        put_long(&mut mem, 0x4000, 0x4000);
        assert_eq!(state(&mem), None);
    }
}
