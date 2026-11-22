//! Whether the guest has events to handle: the Event Manager's queue, and the
//! windows the Window Manager has to update, read from guest memory.

use super::window::window_record;
use super::{Guest, Rect, lowmem};
use crate::bus::Address;

/// An event in the Event Manager's queue: what it is, and when it was posted,
/// which together tell one from another
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuedEvent {
    /// `evtQWhat`: the event's type, 7 for a disk being inserted
    pub what: u16,
    /// `evtQMessage`
    pub message: u32,
    /// `evtQWhen`: the tick count at which it was posted
    pub when: u32,
}

/// What the guest has to handle, short of new input
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventState {
    /// As for [`super::WindowList::application`]
    pub application: Option<String>,
    /// Events posted and not yet taken, oldest first
    pub events: Vec<QueuedEvent>,
    /// Visible windows of the current application with a part to redraw,
    /// which the Event Manager reports as update events: each window's
    /// address, and the bounds of its update region
    pub updates: Vec<(Address, Rect)>,
}

impl EventState {
    /// Whether there is nothing to handle: an application asking for an event
    /// now gets a null event
    pub fn is_idle(&self) -> bool {
        self.events.is_empty() && self.updates.is_empty()
    }

    /// Whether there is nothing new to handle, given the state at the same
    /// application's previous request, if it is known.
    ///
    /// An application handles an update event before its next request, which
    /// clears the window's update region. So a region that is still the same
    /// at the next request is one the application ignores (it never calls
    /// `BeginUpdate`, or masks update events out), and waiting for it would
    /// never end. Such a region is not counted. A new or changed region is.
    ///
    /// An event in the queue is the same: an application takes the events it
    /// asks for at each request, so one that is still there, the same, at the
    /// next is one it doesn't ask for. The Finder's modal "not shut down
    /// properly" alert is such a case: it leaves the disk-inserted event
    /// posted at boot in the queue, as the alert's own requests don't take it.
    /// A new event is counted.
    pub fn is_idle_after(&self, previous: Option<&Self>) -> bool {
        let Some(previous) = previous else {
            return self.is_idle();
        };
        self.events.iter().all(|e| previous.events.contains(e))
            && (self.updates.is_empty() || previous.updates == self.updates)
    }
}

/// Field offsets of the event queue header, and of its entries
mod event_queue {
    use crate::bus::Address;

    /// qHead of the queue header
    pub const Q_HEAD: Address = 0x02;
    /// qLink of an entry
    pub const Q_LINK: Address = 0x00;
    /// evtQWhat (word), evtQMessage (long) and evtQWhen (long) of an entry
    pub const WHAT: Address = 0x06;
    pub const MESSAGE: Address = 0x08;
    pub const WHEN: Address = 0x0C;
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

/// Whether `address` is in the current application's own code: in its heap
/// zone, which is where its code is loaded, up to the base of its stack. Not
/// the System's, which is below it, or the ROM's, which is above. A request for
/// an event from the System, such as the one `WaitNextEvent` makes of
/// `GetNextEvent`, is not the application's.
///
/// `read` is as for [`read_event_state`]. None if the zone can't be read.
pub fn in_application_code(
    read: impl FnMut(Address) -> Option<u8>,
    address: Address,
) -> Option<bool> {
    let mut guest = Guest::new(read)?;
    let zone = guest.ptr(lowmem::APPL_ZONE)?;
    let stack = guest.ptr(lowmem::CUR_STACK_BASE)?;
    Some(zone != 0 && (zone..stack).contains(&address))
}

/// Reads what the guest has to handle: the events in the queue, and the
/// windows to update.
///
/// `read` reads a byte of memory at a logical address. Returns `None` if the
/// queue or the window list can't be read, or doesn't hold together.
pub fn read_event_state(read: impl FnMut(Address) -> Option<u8>) -> Option<EventState> {
    let mut guest = Guest::new(read)?;
    let application = guest.application()?;

    let mut events = vec![];
    let mut entry = guest.ptr(lowmem::EVENT_QUEUE.wrapping_add(event_queue::Q_HEAD))?;
    while entry != 0 {
        if events.len() == MAX_QUEUED {
            return None;
        }
        events.push(QueuedEvent {
            what: guest.u16(entry.wrapping_add(event_queue::WHAT))?,
            message: guest.u32(entry.wrapping_add(event_queue::MESSAGE))?,
            when: guest.u32(entry.wrapping_add(event_queue::WHEN))?,
        });
        entry = guest.ptr(entry.wrapping_add(event_queue::Q_LINK))?;
    }

    let mut windows = 0;
    let mut updates = vec![];
    let mut window = guest.ptr(lowmem::WINDOW_LIST)?;
    while window != 0 {
        if window & 1 != 0 || windows == MAX_WINDOWS {
            return None;
        }
        windows += 1;
        let visible = guest.u8(window.wrapping_add(window_record::VISIBLE))? != 0;
        let update = guest.region_bounds(window.wrapping_add(window_record::UPDATE_RGN))?;
        if let Some(r) = update.filter(|r| visible && r.top < r.bottom && r.left < r.right) {
            updates.push((window, r));
        }
        window = guest.ptr(window.wrapping_add(window_record::NEXT_WINDOW))?;
    }

    Some(EventState {
        application,
        events,
        updates,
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
    fn application_code_is_between_the_heap_zone_and_the_stack() {
        let mut mem = memory();
        put_long(&mut mem, 0x02AA, 0x0070_0000);
        put_long(&mut mem, 0x0908, 0x0078_0000);
        let at = |address| in_application_code(|a| mem.get(&a).copied(), address);
        assert_eq!(at(0x006E_046C), Some(false));
        assert_eq!(at(0x0070_0000), Some(true));
        assert_eq!(at(0x0074_6604), Some(true));
        assert_eq!(at(0x0078_0000), Some(false));
        assert_eq!(at(0x4080_0000), Some(false));
        // No zone yet: not the application's
        put_long(&mut mem, 0x02AA, 0);
        assert_eq!(
            in_application_code(|a| mem.get(&a).copied(), 0x0074_6604),
            Some(false)
        );
    }

    #[test]
    fn idle() {
        let state = state(&memory()).unwrap();
        assert_eq!(
            state,
            EventState {
                application: Some("Finder".to_string()),
                events: vec![],
                updates: vec![]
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
        // A disk event, and a mouse down
        put(&mut mem, 0x4004, &[0; 0x20]);
        put(&mut mem, 0x4104, &[0; 0x20]);
        put(&mut mem, 0x4006, &[0, 7]);
        put_long(&mut mem, 0x4008, 8);
        put_long(&mut mem, 0x400C, 0x38B);
        put(&mut mem, 0x4106, &[0, 1]);
        let state = state(&mem).unwrap();
        assert_eq!(
            state.events,
            vec![
                QueuedEvent {
                    what: 7,
                    message: 8,
                    when: 0x38B
                },
                QueuedEvent {
                    what: 1,
                    message: 0,
                    when: 0
                }
            ]
        );
        assert!(!state.is_idle());
    }

    #[test]
    fn an_event_the_application_never_takes_is_not_waited_for() {
        let mut mem = memory();
        put_long(&mut mem, 0x014C, 0x4000);
        put_long(&mut mem, 0x4000, 0);
        put(&mut mem, 0x4004, &[0; 0x20]);
        put(&mut mem, 0x4104, &[0; 0x20]);
        put(&mut mem, 0x4006, &[0, 7]);
        put_long(&mut mem, 0x400C, 0x38B);
        let first = state(&mem).unwrap();
        // The first time it is something to handle, and so while there is
        // nothing to compare with
        assert!(!first.is_idle_after(None));
        assert!(!first.is_idle_after(Some(&state(&memory()).unwrap())));
        // Still the same at the next request: not taken, so not waited for
        assert!(first.is_idle_after(Some(&first)));
        // But a new event is, even with the old one still there
        put_long(&mut mem, 0x4000, 0x4100);
        put_long(&mut mem, 0x4100, 0);
        put(&mut mem, 0x4106, &[0, 3]);
        let second = state(&mem).unwrap();
        assert!(!second.is_idle_after(Some(&first)));
        // And the same event posted again, later, is a new one
        let mut later = first.clone();
        later.events[0].when += 1;
        assert!(!later.is_idle_after(Some(&first)));
    }

    #[test]
    fn window_to_update() {
        let mut mem = memory();
        put_long(&mut mem, 0x1004, 0x2100);
        put(&mut mem, 0x2100, &[0, 10, 0, 20, 0, 30, 0, 40, 0, 50]);
        let state = state(&mem).unwrap();
        assert_eq!(state.updates.len(), 1);
        assert!(!state.is_idle());
    }

    #[test]
    fn update_the_application_ignores() {
        let mut mem = memory();
        put_long(&mut mem, 0x1004, 0x2100);
        put(&mut mem, 0x2100, &[0, 10, 0, 20, 0, 30, 0, 40, 0, 50]);
        let first = state(&mem).unwrap();
        // New: nothing to compare with, or the update is a different one
        assert!(!first.is_idle_after(None));
        let mut other = first.clone();
        other.updates[0].1.right += 1;
        assert!(!other.is_idle_after(Some(&first)));
        assert!(!first.is_idle_after(Some(&state(&memory()).unwrap())));
        // Still the same at the next request: ignored
        assert!(first.is_idle_after(Some(&first)));
        // But not with a new event queued
        let mut queued = first.clone();
        queued.events.push(QueuedEvent {
            what: 1,
            message: 0,
            when: 5,
        });
        assert!(!queued.is_idle_after(Some(&first)));
    }

    #[test]
    fn nothing_to_handle_is_idle_after_anything() {
        let idle = state(&memory()).unwrap();
        assert!(idle.is_idle_after(None));
        assert!(idle.is_idle_after(Some(&idle)));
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
