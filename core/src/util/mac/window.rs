//! The Window Manager's window list, with the controls of each window and the
//! items of each dialog, read from guest memory.

use super::resource::resource_id;
use super::{Guest, Rect, lowmem};
use crate::bus::Address;

/// What a window belongs to, from its `windowKind`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    /// A desk accessory's, with the reference number of its driver
    DeskAccessory(i16),
    /// A Dialog Manager dialog or alert (`dialogKind`)
    Dialog,
    /// The application's own (`userKind`)
    Application,
    /// Any other kind, as the window has it
    Other(i16),
}

impl From<i16> for WindowKind {
    fn from(kind: i16) -> Self {
        match kind {
            ..0 => Self::DeskAccessory(kind),
            2 => Self::Dialog,
            8 => Self::Application,
            _ => Self::Other(kind),
        }
    }
}

/// What a control is, from its definition function: the 'CDEF' resource it
/// uses, and the variation code that picks among a CDEF's kinds
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    PushButton,
    CheckBox,
    RadioButton,
    ScrollBar,
    PopupMenu,
    /// Any other, or one whose definition function isn't a loaded resource
    /// that can be found: its 'CDEF' ID if known
    Custom {
        cdef: Option<i16>,
    },
}

impl ControlKind {
    /// The kind of the control whose definition function is the 'CDEF'
    /// `cdef` (the standard ones are 0 for buttons, 1 for scroll bars and 63
    /// for pop-up menus), with `variation`. Bit 3 of a variation is
    /// `useWFont`, which doesn't change the kind.
    pub const fn from_definition(cdef: Option<i16>, variation: u8) -> Self {
        match (cdef, variation & 7) {
            (Some(0), 0) => Self::PushButton,
            (Some(0), 1) => Self::CheckBox,
            (Some(0), 2) => Self::RadioButton,
            (Some(1), _) => Self::ScrollBar,
            (Some(63), _) => Self::PopupMenu,
            _ => Self::Custom { cdef },
        }
    }
}

/// How a control is highlighted, from its `contrlHilite`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlHilite {
    /// Active, and not highlighted
    Active,
    /// Dimmed: the control doesn't respond to the mouse
    Inactive,
    /// Active, with the given part highlighted, as while it is pressed
    Part(u8),
}

impl From<u8> for ControlHilite {
    fn from(hilite: u8) -> Self {
        match hilite {
            0 => Self::Active,
            255 => Self::Inactive,
            part => Self::Part(part),
        }
    }
}

/// A control of a window: a button, check box, radio button, scroll bar, or
/// one an application defines
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Control {
    /// The ControlHandle
    pub handle: Address,
    pub kind: ControlKind,
    pub title: String,
    /// In global coordinates
    pub bounds: Rect,
    pub visible: bool,
    pub hilite: ControlHilite,
    pub value: i16,
    pub min: i16,
    pub max: i16,
    pub ref_con: u32,
}

/// The type of a dialog item, from its `itemType` without `itemDisable`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogItemKind {
    /// Drawn by the application (`userItem`)
    User,
    /// Balloon Help resources (`helpItem`)
    Help,
    Button,
    CheckBox,
    RadioButton,
    /// A control from a 'CNTL' resource (`resCtrl`)
    ResourceControl,
    StaticText,
    EditText,
    Icon,
    Picture,
    /// Any other type, as the item has it
    Other(u8),
}

impl From<u8> for DialogItemKind {
    fn from(item_type: u8) -> Self {
        match item_type {
            0 => Self::User,
            1 => Self::Help,
            4 => Self::Button,
            5 => Self::CheckBox,
            6 => Self::RadioButton,
            7 => Self::ResourceControl,
            8 => Self::StaticText,
            16 => Self::EditText,
            32 => Self::Icon,
            64 => Self::Picture,
            _ => Self::Other(item_type),
        }
    }
}

impl DialogItemKind {
    /// Whether the item is a control, of the window's control list
    pub const fn is_control(self) -> bool {
        matches!(
            self,
            Self::Button | Self::CheckBox | Self::RadioButton | Self::ResourceControl
        )
    }

    /// Whether the item holds text
    pub const fn is_text(self) -> bool {
        matches!(self, Self::StaticText | Self::EditText)
    }
}

/// An item of a dialog's item list
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogItem {
    /// The item number, from 1, as the Dialog Manager calls them
    pub number: i16,
    pub kind: DialogItemKind,
    /// Whether clicking the item reports it to the application
    pub enabled: bool,
    /// In global coordinates
    pub bounds: Rect,
    /// The text of a static or edit text item
    pub text: Option<String>,
    /// The ControlHandle of a control item, as [`Control::handle`] has it
    pub control: Option<Address>,
}

/// The Dialog Manager's part of a dialog window
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    pub items: Vec<DialogItem>,
    /// The number of the edit text item that has the insertion point
    pub edit_field: Option<i16>,
    /// The number of the item that Return and Enter stand for
    pub default_item: i16,
}

/// A window of the Window Manager's window list
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// The WindowPtr
    pub ptr: Address,
    pub title: String,
    pub kind: WindowKind,
    pub visible: bool,
    /// Highlighted, as the active window is
    pub hilited: bool,
    pub has_close_box: bool,
    /// The bounds of the whole window, frame included, in global coordinates.
    /// None while the window has no structure region (nil handle).
    pub structure: Option<Rect>,
    /// The bounds of the content area, in global coordinates. None while the
    /// window has no content region (nil handle).
    pub content: Option<Rect>,
    pub ref_con: u32,
    /// Front to back, as the control list has them
    pub controls: Vec<Control>,
    /// Of a dialog window only
    pub dialog: Option<Dialog>,
}

/// The windows of the current application, as its window list has them
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowList {
    /// The name of the current application, whose low-memory globals were
    /// read: under MultiFinder and System 7, each process has its own. None
    /// before the first application has one, as while the system starts up.
    pub application: Option<String>,
    /// Front to back
    pub windows: Vec<Window>,
}

/// Field offsets of a GrafPort, and of a CGrafPort where they differ
mod graf_port {
    use crate::bus::Address;

    /// portBits.bounds of a GrafPort
    pub const PORT_BITS_BOUNDS: Address = 0x08;
    /// portPixMap of a CGrafPort
    pub const PORT_PIX_MAP: Address = 0x02;
    /// portBits.rowBytes of a GrafPort, portVersion of a CGrafPort
    pub const PORT_VERSION: Address = 0x06;
    /// The top two bits of portVersion are set in a CGrafPort
    pub const CGRAFPORT_FLAGS: u16 = 0xC000;
    /// bounds of a PixMap
    pub const PIX_MAP_BOUNDS: Address = 0x06;
}

/// Field offsets of a WindowRecord, and of a CWindowRecord, which has the
/// same layout. Its GrafPort takes the first 108 bytes.
pub(super) mod window_record {
    use crate::bus::Address;

    pub const WINDOW_KIND: Address = 0x6C;
    pub const VISIBLE: Address = 0x6E;
    pub const HILITED: Address = 0x6F;
    pub const GO_AWAY_FLAG: Address = 0x70;
    pub const STRUC_RGN: Address = 0x72;
    pub const CONT_RGN: Address = 0x76;
    pub const UPDATE_RGN: Address = 0x7A;
    pub const TITLE_HANDLE: Address = 0x86;
    pub const CONTROL_LIST: Address = 0x8C;
    pub const NEXT_WINDOW: Address = 0x90;
    pub const REF_CON: Address = 0x98;
}

/// Field offsets of a DialogRecord, which starts with a WindowRecord
mod dialog_record {
    use crate::bus::Address;

    pub const ITEMS: Address = 0x9C;
    pub const EDIT_FIELD: Address = 0xA4;
    pub const A_DEF_ITEM: Address = 0xA8;
}

/// Field offsets of a ControlRecord
mod control_record {
    use crate::bus::Address;

    pub const NEXT_CONTROL: Address = 0x00;
    pub const CONTRL_RECT: Address = 0x08;
    pub const CONTRL_VIS: Address = 0x10;
    pub const CONTRL_HILITE: Address = 0x11;
    pub const CONTRL_VALUE: Address = 0x12;
    pub const CONTRL_MIN: Address = 0x14;
    pub const CONTRL_MAX: Address = 0x16;
    /// A handle to the definition function, with the variation code in its
    /// top byte
    pub const CONTRL_DEF_PROC: Address = 0x18;
    pub const CONTRL_RF_CON: Address = 0x24;
    pub const CONTRL_TITLE: Address = 0x28;
}

/// Field offsets of an entry of a dialog's item list in memory, which has the
/// layout of a 'DITL' resource, with the handles filled in
mod item_entry {
    use crate::bus::Address;

    pub const HANDLE: Address = 0x00;
    pub const DISPLAY_RECT: Address = 0x04;
    pub const ITEM_TYPE: Address = 0x0C;
    pub const DATA_LENGTH: Address = 0x0D;
    /// The data follows, padded to an even length
    pub const DATA: Address = 0x0E;
    /// Set in `itemType` for an item that isn't reported when clicked
    pub const ITEM_DISABLE: u8 = 0x80;
}

/// More windows than an application could have: a longer list is taken for a
/// corrupt one.
const MAX_WINDOWS: usize = 256;
/// More controls than a window could have, as for [`MAX_WINDOWS`]
const MAX_CONTROLS: usize = 256;
/// More items than a dialog could have, as for [`MAX_WINDOWS`]
const MAX_ITEMS: i16 = 1024;
/// The most text TextEdit holds, so the most a text item can
const MAX_ITEM_TEXT: u32 = 32 * 1024;

/// Reads the window list of the Classic Mac OS Window Manager, with the
/// controls of each window and the items of each dialog.
///
/// `read` reads a byte of memory at a logical address. Returns `None` if
/// anything the list refers to can't be read, or if it doesn't hold together:
/// a window pointer that is odd, a list of windows or controls with a cycle or
/// more entries than an application could have. Memory read while the Toolbox
/// changes it may look like that.
pub fn read_window_list(read: impl FnMut(Address) -> Option<u8>) -> Option<WindowList> {
    let mut guest = Guest::new(read)?;
    let application = guest.application()?;

    let mut windows: Vec<Window> = Vec::new();
    let mut ptr = guest.ptr(lowmem::WINDOW_LIST)?;
    while ptr != 0 {
        if ptr & 1 != 0 || windows.len() == MAX_WINDOWS || windows.iter().any(|w| w.ptr == ptr) {
            return None;
        }
        windows.push(read_window(&mut guest, ptr)?);
        ptr = guest.ptr(ptr.wrapping_add(window_record::NEXT_WINDOW))?;
    }
    Some(WindowList {
        application,
        windows,
    })
}

fn read_window<F: FnMut(Address) -> Option<u8>>(
    guest: &mut Guest<F>,
    ptr: Address,
) -> Option<Window> {
    use window_record::*;

    let field = |offset| ptr.wrapping_add(offset);
    let title = match guest.ptr(field(TITLE_HANDLE))? {
        0 => String::new(),
        handle => guest.deref(handle).and_then(|t| guest.pstring(t))?,
    };
    let kind = WindowKind::from(guest.i16(field(WINDOW_KIND))?);
    let origin = port_origin(guest, ptr)?;
    let control_list = guest.ptr(field(CONTROL_LIST))?;
    Some(Window {
        ptr,
        title,
        kind,
        visible: guest.u8(field(VISIBLE))? != 0,
        hilited: guest.u8(field(HILITED))? != 0,
        has_close_box: guest.u8(field(GO_AWAY_FLAG))? != 0,
        structure: guest.region_bounds(field(STRUC_RGN))?,
        content: guest.region_bounds(field(CONT_RGN))?,
        ref_con: guest.u32(field(REF_CON))?,
        controls: read_controls(guest, control_list, origin)?,
        dialog: match kind {
            WindowKind::Dialog => Some(read_dialog(guest, ptr, origin)?),
            _ => None,
        },
    })
}

/// The top left corner of the port at `port` in global coordinates, as
/// (vertical, horizontal): what a local point is offset by to make it global
fn port_origin<F: FnMut(Address) -> Option<u8>>(
    guest: &mut Guest<F>,
    port: Address,
) -> Option<(i16, i16)> {
    use graf_port::*;

    let bounds = if guest.u16(port.wrapping_add(PORT_VERSION))? & CGRAFPORT_FLAGS == CGRAFPORT_FLAGS
    {
        let pix_map = guest.ptr(port.wrapping_add(PORT_PIX_MAP))?;
        let pix_map = guest.deref(pix_map)?;
        guest.rect(pix_map.wrapping_add(PIX_MAP_BOUNDS))?
    } else {
        guest.rect(port.wrapping_add(PORT_BITS_BOUNDS))?
    };
    // A port's bounds are its bit image's, in local coordinates: the image
    // starts at the top left of the screen.
    Some((bounds.top.wrapping_neg(), bounds.left.wrapping_neg()))
}

/// `rect` of a port with its top left at `origin`, in global coordinates
const fn to_global(rect: Rect, (v, h): (i16, i16)) -> Rect {
    Rect {
        top: rect.top.wrapping_add(v),
        left: rect.left.wrapping_add(h),
        bottom: rect.bottom.wrapping_add(v),
        right: rect.right.wrapping_add(h),
    }
}

fn read_controls<F: FnMut(Address) -> Option<u8>>(
    guest: &mut Guest<F>,
    first: Address,
    origin: (i16, i16),
) -> Option<Vec<Control>> {
    use control_record::*;

    let mut controls: Vec<Control> = Vec::new();
    let mut handle = first;
    while handle != 0 {
        if controls.len() == MAX_CONTROLS || controls.iter().any(|c| c.handle == handle) {
            return None;
        }
        let record = guest.deref(handle)?;
        let field = move |offset| record.wrapping_add(offset);
        // The kind is more than the window needs: if the resource maps can't
        // be read it is an unknown one, and the control is still read
        let def_proc = guest.u32(field(CONTRL_DEF_PROC))?;
        let cdef = resource_id(guest, b"CDEF", def_proc).flatten();
        controls.push(Control {
            handle,
            kind: ControlKind::from_definition(cdef, (def_proc >> 24) as u8),
            title: guest.pstring(field(CONTRL_TITLE))?,
            bounds: to_global(guest.rect(field(CONTRL_RECT))?, origin),
            visible: guest.u8(field(CONTRL_VIS))? != 0,
            hilite: guest.u8(field(CONTRL_HILITE))?.into(),
            value: guest.i16(field(CONTRL_VALUE))?,
            min: guest.i16(field(CONTRL_MIN))?,
            max: guest.i16(field(CONTRL_MAX))?,
            ref_con: guest.u32(field(CONTRL_RF_CON))?,
        });
        handle = guest.ptr(field(NEXT_CONTROL))?;
    }
    Some(controls)
}

fn read_dialog<F: FnMut(Address) -> Option<u8>>(
    guest: &mut Guest<F>,
    ptr: Address,
    origin: (i16, i16),
) -> Option<Dialog> {
    use dialog_record::*;

    let edit_field = guest.i16(ptr.wrapping_add(EDIT_FIELD))?;
    let default_item = guest.i16(ptr.wrapping_add(A_DEF_ITEM))?;
    let items = guest.ptr(ptr.wrapping_add(ITEMS))?;
    Some(Dialog {
        items: read_items(guest, items, origin)?,
        // editField is the item number less one, or -1
        edit_field: (edit_field >= 0).then(|| edit_field.saturating_add(1)),
        default_item,
    })
}

/// The text of a static text item as the Dialog Manager draws it: `^0` to
/// `^3` stand for the strings `ParamText` set, as in the alert that says an
/// application "has unexpectedly quit". A string that can't be read is left
/// as the placeholder.
fn substitute_params<F: FnMut(Address) -> Option<u8>>(guest: &mut Guest<F>, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let param = chars.peek().and_then(|d| d.to_digit(10)).filter(|&n| n < 4);
        match (c, param) {
            ('^', Some(n)) => {
                chars.next();
                match guest.param_text(n) {
                    Some(s) => out.push_str(&s),
                    None => out.push_str(&format!("^{n}")),
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn read_items<F: FnMut(Address) -> Option<u8>>(
    guest: &mut Guest<F>,
    handle: Address,
    origin: (i16, i16),
) -> Option<Vec<DialogItem>> {
    use item_entry::*;

    let list = guest.deref(handle)?;
    // The number of items less one
    let count = guest.i16(list)?.checked_add(1)?;
    if !(0..=MAX_ITEMS).contains(&count) {
        return None;
    }

    let mut items = Vec::with_capacity(count as usize);
    let mut entry = list.wrapping_add(2);
    for number in 1..=count {
        let field = move |offset| entry.wrapping_add(offset);
        let item_type = guest.u8(field(ITEM_TYPE))?;
        let kind = DialogItemKind::from(item_type & !ITEM_DISABLE);
        let item_handle = guest.ptr(field(HANDLE))?;
        items.push(DialogItem {
            number,
            kind,
            enabled: item_type & ITEM_DISABLE == 0,
            bounds: to_global(guest.rect(field(DISPLAY_RECT))?, origin),
            text: match (kind.is_text(), item_handle) {
                (false, _) => None,
                (true, 0) => Some(String::new()),
                (true, h) => {
                    let text = super::macroman_to_utf8(&guest.handle_bytes(h, MAX_ITEM_TEXT)?);
                    Some(match kind {
                        DialogItemKind::StaticText => substitute_params(guest, &text),
                        _ => text,
                    })
                }
            },
            control: kind.is_control().then_some(item_handle).filter(|&h| h != 0),
        });
        let data_len = Address::from(guest.u8(field(DATA_LENGTH))?);
        entry = field(DATA + ((data_len + 1) & !1));
    }
    Some(items)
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

    fn put_word(mem: &mut Memory, addr: u32, value: i16) {
        put(mem, addr, &value.to_be_bytes());
    }

    fn put_long(mem: &mut Memory, addr: u32, value: u32) {
        put(mem, addr, &value.to_be_bytes());
    }

    fn put_rect(mem: &mut Memory, addr: u32, [top, left, bottom, right]: [i16; 4]) {
        for (i, v) in [top, left, bottom, right].iter().enumerate() {
            put_word(mem, addr + 2 * i as u32, *v);
        }
    }

    const fn rect(top: i16, left: i16, bottom: i16, right: i16) -> Rect {
        Rect {
            top,
            left,
            bottom,
            right,
        }
    }

    /// A blank window record at `ptr`, linked to `next`, whose port has its
    /// top left at the top left of the screen
    fn put_window(mem: &mut Memory, ptr: u32, next: u32) {
        put(mem, ptr, &[0; 0xAA]);
        put_long(mem, ptr + 0x90, next);
    }

    /// A relocatable block of a 24-bit zone at `block`, of `data`, whose
    /// master pointer at `handle` has its lock flag set
    fn put_block(mem: &mut Memory, handle: u32, block: u32, data: &[u8]) {
        let physical = (8 + data.len() as u32 + 3) & !3;
        let correction = physical - 8 - data.len() as u32;
        put_long(mem, block - 8, ((0x40 | correction) << 24) | physical);
        put(mem, block, data);
        put_long(mem, handle, 0x8000_0000 | block);
    }

    /// A blank control record of `title`, linked to `next`
    fn put_control(mem: &mut Memory, handle: u32, record: u32, next: u32, title: &[u8]) {
        let mut data = vec![0; 0x28];
        data.push(title.len() as u8);
        data.extend_from_slice(title);
        put_block(mem, handle, record, &data);
        put_long(mem, record, next);
    }

    /// 24-bit mode, with the Finder current and two windows: an application
    /// window with a scroll bar, and a desk accessory's without a title or
    /// regions.
    fn memory() -> Memory {
        let mut mem = HashMap::new();
        put(&mut mem, 0x0CB2, &[0]);
        put(&mut mem, 0x0910, b"\x06Finder");
        put_long(&mut mem, 0x09D6, 0x3000);

        put_window(&mut mem, 0x3000, 0x3100);
        // Content area at (60, 3)
        put_rect(&mut mem, 0x3008, [-60, -3, 282, 509]);
        put_word(&mut mem, 0x306C, 8);
        put(&mut mem, 0x306E, &[1, 0xFF, 1]);
        put_long(&mut mem, 0x3072, 0x1100);
        put_long(&mut mem, 0x3076, 0x1104);
        put_long(&mut mem, 0x3086, 0x1108);
        put_long(&mut mem, 0x308C, 0x110C);
        put_long(&mut mem, 0x3098, 0x1234_5678);
        put_block(
            &mut mem,
            0x1100,
            0x4000,
            &[0, 10, 0, 40, 0, 2, 0, 200, 1, 44],
        );
        put_block(
            &mut mem,
            0x1104,
            0x4100,
            &[0, 10, 0, 60, 0, 3, 0, 199, 1, 43],
        );
        put_block(&mut mem, 0x1108, 0x4200, b"\x05Hello");
        put_control(&mut mem, 0x110C, 0x4300, 0, b"");
        put_rect(&mut mem, 0x4308, [-1, 225, 124, 241]);
        put(&mut mem, 0x4310, &[0xFF, 255]);
        put_word(&mut mem, 0x4312, 5);
        put_word(&mut mem, 0x4316, 10);

        put_window(&mut mem, 0x3100, 0);
        put_word(&mut mem, 0x316C, -12);
        mem
    }

    /// A color dialog in front of the windows of [`memory`], with its content
    /// area at (100, 50), and the items: an OK button, a disabled static text
    /// and an edit text with the insertion point.
    fn dialog_memory() -> Memory {
        let mut mem = memory();
        put_long(&mut mem, 0x09D6, 0x3200);
        put_window(&mut mem, 0x3200, 0x3000);
        put_long(&mut mem, 0x3202, 0x1200);
        put(&mut mem, 0x3206, &[0xC0, 0]);
        put_block(&mut mem, 0x1200, 0x5000, &[0; 0x0E]);
        put_rect(&mut mem, 0x5006, [-100, -50, 242, 462]);
        put_word(&mut mem, 0x326C, 2);
        put_long(&mut mem, 0x328C, 0x1204);
        put_long(&mut mem, 0x329C, 0x1208);
        put_word(&mut mem, 0x32A4, 2);
        put_word(&mut mem, 0x32A8, 1);
        put_control(&mut mem, 0x1204, 0x5100, 0, b"OK");
        put_rect(&mut mem, 0x5108, [70, 160, 90, 220]);

        let mut items = Vec::new();
        items.extend_from_slice(&2_i16.to_be_bytes());
        // OK button: the title is the data
        items.extend_from_slice(&0x1204_u32.to_be_bytes());
        items.extend_from_slice(&[0, 70, 0, 160, 0, 90, 0, 220, 4, 2]);
        items.extend_from_slice(b"OK");
        // Static text, its data of odd length padded
        items.extend_from_slice(&0x120C_u32.to_be_bytes());
        items.extend_from_slice(&[0, 10, 0, 10, 0, 30, 0, 200, 0x88, 3]);
        items.extend_from_slice(b"Nam\0");
        // Edit text
        items.extend_from_slice(&0x1210_u32.to_be_bytes());
        items.extend_from_slice(&[0, 40, 0, 10, 0, 56, 0, 200, 16, 0]);
        put_block(&mut mem, 0x1208, 0x5200, &items);
        put_block(&mut mem, 0x120C, 0x5300, b"Name:");
        put_block(&mut mem, 0x1210, 0x5400, b"Untitled");
        mem
    }

    fn windows(mem: &Memory) -> Option<WindowList> {
        read_window_list(|addr| mem.get(&addr).copied())
    }

    fn front(mem: &Memory) -> Option<Window> {
        windows(mem).and_then(|l| l.windows.into_iter().next())
    }

    #[test]
    fn front_to_back() {
        let expected = WindowList {
            application: Some("Finder".to_string()),
            windows: vec![
                Window {
                    ptr: 0x3000,
                    title: "Hello".to_string(),
                    kind: WindowKind::Application,
                    visible: true,
                    hilited: true,
                    has_close_box: true,
                    structure: Some(rect(40, 2, 200, 300)),
                    content: Some(rect(60, 3, 199, 299)),
                    ref_con: 0x1234_5678,
                    controls: vec![Control {
                        handle: 0x110C,
                        kind: ControlKind::Custom { cdef: None },
                        title: String::new(),
                        bounds: rect(59, 228, 184, 244),
                        visible: true,
                        hilite: ControlHilite::Inactive,
                        value: 5,
                        min: 0,
                        max: 10,
                        ref_con: 0,
                    }],
                    dialog: None,
                },
                Window {
                    ptr: 0x3100,
                    title: String::new(),
                    kind: WindowKind::DeskAccessory(-12),
                    visible: false,
                    hilited: false,
                    has_close_box: false,
                    structure: None,
                    content: None,
                    ref_con: 0,
                    controls: vec![],
                    dialog: None,
                },
            ],
        };
        assert_eq!(windows(&memory()), Some(expected));
    }

    /// A control record at `record`, as `put_control` makes it, whose
    /// definition function is `def_proc`: a handle, and the variation code in
    /// its top byte
    fn put_kinded_control(mem: &mut Memory, handle: u32, record: u32, next: u32, def_proc: u32) {
        put_control(mem, handle, record, next, b"");
        put_long(mem, record + 0x18, def_proc);
    }

    #[test]
    fn control_kinds_from_the_resource_maps() {
        use super::super::resource::fixtures::put_map;
        let mut mem = memory();
        // The window's scroll bar (CDEF 1), then a button, a check box, a radio
        // button (all CDEF 0 with a variation), a control whose definition
        // function isn't a resource we know, and a pop-up menu (CDEF 63)
        put_long(&mut mem, 0x0A50, 0x1F00);
        put_map(
            &mut mem,
            0x1F00,
            0x7000,
            0,
            &[(b"CDEF", &[(0, 0x6000), (1, 0x6100), (63, 0x6200)])],
        );
        put_long(&mut mem, 0x4300, 0x1110);
        put_long(&mut mem, 0x4318, 0x0000_6100);
        put_kinded_control(&mut mem, 0x1110, 0x4400, 0x1114, 0x0000_6000);
        // useWFont (8) doesn't change a check box
        put_kinded_control(&mut mem, 0x1114, 0x4500, 0x1118, 0x0900_6000);
        put_kinded_control(&mut mem, 0x1118, 0x4600, 0x111C, 0x0200_6000);
        put_kinded_control(&mut mem, 0x111C, 0x4700, 0x1120, 0x0000_6300);
        put_kinded_control(&mut mem, 0x1120, 0x4800, 0, 0x0000_6200);

        let kinds: Vec<ControlKind> = front(&mem)
            .unwrap()
            .controls
            .iter()
            .map(|c| c.kind)
            .collect();
        assert_eq!(
            kinds,
            [
                ControlKind::ScrollBar,
                ControlKind::PushButton,
                ControlKind::CheckBox,
                ControlKind::RadioButton,
                ControlKind::Custom { cdef: None },
                ControlKind::PopupMenu,
            ]
        );
    }

    #[test]
    fn control_kind_from_cdef_and_variation() {
        use ControlKind::*;
        assert_eq!(ControlKind::from_definition(Some(0), 0), PushButton);
        assert_eq!(ControlKind::from_definition(Some(0), 1), CheckBox);
        assert_eq!(ControlKind::from_definition(Some(0), 2), RadioButton);
        assert_eq!(ControlKind::from_definition(Some(0), 8), PushButton);
        assert_eq!(
            ControlKind::from_definition(Some(0), 4),
            Custom { cdef: Some(0) }
        );
        assert_eq!(ControlKind::from_definition(Some(1), 0), ScrollBar);
        assert_eq!(ControlKind::from_definition(Some(63), 0), PopupMenu);
        assert_eq!(
            ControlKind::from_definition(Some(128), 0),
            Custom { cdef: Some(128) }
        );
        assert_eq!(ControlKind::from_definition(None, 0), Custom { cdef: None });
    }

    #[test]
    fn dialog_items() {
        let window = front(&dialog_memory()).unwrap();
        assert_eq!(window.kind, WindowKind::Dialog);
        assert_eq!(window.controls.len(), 1);
        assert_eq!(window.controls[0].title, "OK");
        assert_eq!(window.controls[0].bounds, rect(170, 210, 190, 270));
        assert_eq!(
            window.dialog,
            Some(Dialog {
                items: vec![
                    DialogItem {
                        number: 1,
                        kind: DialogItemKind::Button,
                        enabled: true,
                        bounds: rect(170, 210, 190, 270),
                        text: None,
                        control: Some(0x1204),
                    },
                    DialogItem {
                        number: 2,
                        kind: DialogItemKind::StaticText,
                        enabled: false,
                        bounds: rect(110, 60, 130, 250),
                        text: Some("Name:".to_string()),
                        control: None,
                    },
                    DialogItem {
                        number: 3,
                        kind: DialogItemKind::EditText,
                        enabled: true,
                        bounds: rect(140, 60, 156, 250),
                        text: Some("Untitled".to_string()),
                        control: None,
                    },
                ],
                edit_field: Some(3),
                default_item: 1,
            })
        );
    }

    #[test]
    fn no_edit_field() {
        let mut mem = dialog_memory();
        put_word(&mut mem, 0x32A4, -1);
        assert_eq!(front(&mem).unwrap().dialog.unwrap().edit_field, None);
    }

    #[test]
    fn nil_text_handle() {
        let mut mem = dialog_memory();
        // Item 3, after the count and items of 16 and 18 bytes
        put_long(&mut mem, 0x5200 + 2 + 16 + 18, 0);
        let items = front(&mem).unwrap().dialog.unwrap().items;
        assert_eq!(items[2].text.as_deref(), Some(""));
    }

    #[test]
    fn text_in_a_32_bit_zone() {
        let mut mem = dialog_memory();
        put(&mut mem, 0x0CB2, &[1]);
        // Clear the flags of every master pointer, as in 32-bit mode
        for handle in (0x1100..0x1214).step_by(4) {
            if let Some(&flags) = mem.get(&handle) {
                put(&mut mem, handle, &[flags & 0x7F]);
            }
        }
        // 32-bit headers of the texts, the only blocks read for their size
        put(&mut mem, 0x5300 - 12, &[0x80, 0, 0, 3, 0, 0, 0, 20]);
        put(&mut mem, 0x5400 - 12, &[0x80, 0, 0, 0, 0, 0, 0, 20]);
        let items = front(&mem).unwrap().dialog.unwrap().items;
        assert_eq!(items[1].text.as_deref(), Some("Name:"));
        assert_eq!(items[2].text.as_deref(), Some("Untitled"));
    }

    #[test]
    fn too_many_items() {
        let mut mem = dialog_memory();
        put_word(&mut mem, 0x5200, MAX_ITEMS);
        assert_eq!(windows(&mem), None);
    }

    #[test]
    fn param_text_in_static_text() {
        let mut mem = dialog_memory();
        put_block(&mut mem, 0x120C, 0x5300, b"^0 quit ^1^4 ^");
        // ^0 is set; ^1 to ^3 never were
        put_long(&mut mem, 0x0AA0, 0x1214);
        put_block(&mut mem, 0x1214, 0x5500, b"\x08LoopTest");
        for n in 1..4 {
            put_long(&mut mem, 0x0AA0 + 4 * n, 0);
        }
        let window = front(&mem).unwrap();
        let items = window.dialog.unwrap().items;
        assert_eq!(items[1].text.as_deref(), Some("LoopTest quit ^4 ^"));
        // Edit text is not substituted
        put_block(&mut mem, 0x1210, 0x5400, b"^0");
        let items = front(&mem).unwrap().dialog.unwrap().items;
        assert_eq!(items[2].text.as_deref(), Some("^0"));
    }

    #[test]
    fn unreadable_param_text_is_left() {
        let mut mem = dialog_memory();
        put_block(&mut mem, 0x120C, 0x5300, b"^0 failed");
        let items = front(&mem).unwrap().dialog.unwrap().items;
        assert_eq!(items[1].text.as_deref(), Some("^0 failed"));
    }

    #[test]
    fn negative_item_count() {
        let mut mem = dialog_memory();
        put_word(&mut mem, 0x5200, -2);
        assert_eq!(windows(&mem), None);
    }

    #[test]
    fn unreadable_item_text() {
        let mut mem = dialog_memory();
        mem.remove(&0x5402);
        assert_eq!(windows(&mem), None);
    }

    #[test]
    fn control_cycle() {
        let mut mem = memory();
        put_long(&mut mem, 0x4300, 0x110C);
        assert_eq!(windows(&mem), None);
    }

    #[test]
    fn no_application_yet() {
        let mut mem = memory();
        put(&mut mem, 0x0910, &[0xFF]);
        let list = windows(&mem).unwrap();
        assert_eq!(list.application, None);
        assert_eq!(list.windows.len(), 2);
    }

    #[test]
    fn no_windows() {
        let mut mem = memory();
        put_long(&mut mem, 0x09D6, 0);
        assert_eq!(windows(&mem).map(|l| l.windows), Some(vec![]));
    }

    #[test]
    fn flags_are_an_address_in_32_bit_mode() {
        let mut mem = memory();
        put(&mut mem, 0x0CB2, &[1]);
        assert_eq!(windows(&mem), None);
    }

    #[test]
    fn cycle() {
        let mut mem = memory();
        put_long(&mut mem, 0x3190, 0x3000);
        assert_eq!(windows(&mem), None);
    }

    #[test]
    fn odd_window_pointer() {
        let mut mem = memory();
        put_long(&mut mem, 0x3090, 0x3101);
        assert_eq!(windows(&mem), None);
    }

    #[test]
    fn unreadable_window() {
        let mut mem = memory();
        put_long(&mut mem, 0x3090, 0x5000);
        assert_eq!(windows(&mem), None);
    }

    #[test]
    fn purged_title() {
        let mut mem = memory();
        put_long(&mut mem, 0x1108, 0);
        assert_eq!(windows(&mem), None);
    }

    #[test]
    fn too_many_windows() {
        let mut mem = memory();
        let ptr = |i: u32| 0x10_0000 + i * 0x100;
        put_long(&mut mem, 0x09D6, ptr(0));
        for i in 0..=256 {
            put_window(&mut mem, ptr(i), if i == 256 { 0 } else { ptr(i + 1) });
        }
        assert_eq!(windows(&mem), None);
        // One fewer is fine
        put_long(&mut mem, ptr(255) + 0x90, 0);
        assert_eq!(windows(&mem).map(|l| l.windows.len()), Some(256));
    }
}
