//! The Menu Manager's menu bar, read from guest memory.

use super::{Guest, Rect, lowmem, macroman_to_utf8};
use crate::bus::Address;

/// A menu of the menu bar
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    /// The MenuHandle
    pub handle: Address,
    pub id: i16,
    /// None for a title drawn as an icon, as System 7's Help and Application
    /// menus have. The Apple menu's is "\u{F8FF}", the Apple logo.
    pub title: Option<String>,
    /// The title in the menu bar, in global coordinates
    pub title_bounds: Rect,
    /// When the menu is disabled, all its items are, whatever their own flags
    pub enabled: bool,
    /// The bounds of the menu's items while it is pulled down, in global
    /// coordinates: the frame and shadow are outside
    pub open: Option<Rect>,
    pub items: Vec<MenuItem>,
}

/// An item of a menu
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    /// The item number, from 1, as the Menu Manager calls them
    pub number: i16,
    pub text: String,
    /// The item's own flag: see [`Menu::enabled`]
    pub enabled: bool,
    /// The character that, with Command, chooses the item
    pub key_equivalent: Option<char>,
    /// The mark in front of the item, such as a check mark
    pub mark: Option<char>,
    /// The menu ID of the submenu the item opens
    pub submenu: Option<u8>,
    /// The icon number, or 0 for none
    pub icon: u8,
    /// QuickDraw's style bits: bold, italic, underline, outline, shadow,
    /// condense, extend
    pub style: u8,
    /// While the menu is pulled down, the bounds of the item, in global
    /// coordinates. Known for the item under the mouse, and for every item of
    /// a menu whose items are all as high, as in a menu of text items drawn by
    /// the standard menu definition.
    pub bounds: Option<Rect>,
    /// Under the mouse, while the menu is pulled down
    pub highlighted: bool,
}

impl Menu {
    /// Which of the menus System 7 adds to the right of the menu bar this is
    pub const fn system_menu(&self) -> Option<SystemMenu> {
        match self.id {
            menu_info::HELP_MENU_ID => Some(SystemMenu::Help),
            menu_info::APPLICATION_MENU_ID => Some(SystemMenu::Application),
            _ => None,
        }
    }
}

/// A menu that System 7 adds to the right of every application's menu bar
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemMenu {
    /// Balloon Help and Apple Guide
    Help,
    /// The process menu: hide and show applications, switch between them
    Application,
}

impl MenuItem {
    /// Whether the item is a dividing line: the Menu Manager draws one for an
    /// item whose text starts with a hyphen
    pub fn is_separator(&self) -> bool {
        self.text.starts_with('-')
    }
}

/// The current application's menu bar
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuBar {
    /// As for [`super::WindowList::application`]
    pub application: Option<String>,
    /// The height of the menu bar, in pixels
    pub height: i16,
    /// Left to right
    pub menus: Vec<Menu>,
    /// The hierarchical menus, which the items with a `submenu` open: `id` is
    /// the ID those items name. They have no place in the menu bar, so their
    /// `title_bounds` are empty.
    pub submenus: Vec<Menu>,
}

impl MenuBar {
    /// Whether a menu is pulled down, as while the user chooses from it
    pub fn is_open(&self) -> bool {
        self.menus
            .iter()
            .chain(&self.submenus)
            .any(|m| m.open.is_some())
    }
}

/// Field offsets of the menu list: a header, then an entry for each menu of
/// the menu bar, then the hierarchical menus
mod menu_list {
    use crate::bus::Address;

    /// Offset of the last menu's entry
    pub const LAST_MENU: Address = 0x00;
    /// Right edge of the titles laid out from the left. Under System 7, the
    /// Help and Application menus' titles are past it, at the right edge of
    /// the menu bar.
    pub const LAST_RIGHT: Address = 0x02;
    pub const FIRST_ENTRY: Address = 0x06;
    pub const ENTRY_LEN: Address = 6;
    /// MenuHandle, then the left edge of the title (word)
    pub const ENTRY_MENU_LEFT: Address = 0x04;
}

/// Field offsets of a MenuInfo record
mod menu_info {
    pub const MENU_ID: usize = 0x00;
    /// The height of the menu's items, computed by its menu definition when
    /// the menu is pulled down
    pub const MENU_HEIGHT: usize = 0x04;
    pub const ENABLE_FLAGS: usize = 0x0A;
    /// The title (a Pascal string), then the items, then a zero byte
    pub const MENU_DATA: usize = 0x0E;
    /// After each item's text: icon, key equivalent, mark, style
    pub const ITEM_ATTRIBUTES: usize = 4;
    /// Items past the 31st have no enable flag, and are always enabled
    pub const FLAGGED_ITEMS: i16 = 31;
    /// The key equivalent of an item that opens a submenu, whose menu ID is
    /// then in the mark
    pub const H_MENU_CMD: u8 = 0x1B;
    /// A title of this byte, then 4 bytes, is an icon: a handle to an icon
    /// suite
    pub const ICON_TITLE: u8 = 0x01;
    pub const ICON_TITLE_LEN: usize = 5;
    /// kHMHelpMenuID
    pub const HELP_MENU_ID: i16 = -16490;
    /// kApplicationMenuID
    pub const APPLICATION_MENU_ID: i16 = -16489;
}

/// Field offsets of the menu bar definition's state: a header, then an
/// entry for each menu pulled down, as many as `lastMBSave` says
mod mb_save {
    use crate::bus::Address;

    /// Offset of the last entry, 0 when no menu is pulled down
    pub const LAST_MB_SAVE: Address = 0x00;
    /// The bounds of the item under the mouse
    pub const MB_ITEM_RECT: Address = 0x06;
    /// The size of the header and of each entry
    pub const ENTRY_LEN: Address = 28;
    /// The bounds of the menu's items, of an entry
    pub const MB_RECT_SAVE: Address = 0x00;
    /// The offset of the menu's entry in the menu list, of an entry
    pub const MB_ML_OFFSET: Address = 0x0E;
    /// The top of the menu's first item, above the menu when it is scrolled,
    /// of an entry
    pub const MB_TOP_SCROLL: Address = 0x14;
    /// More menus pulled down than a menu bar could have, a submenu of a
    /// submenu of...
    pub const MAX_ENTRIES: Address = 16;
}

/// A menu pulled down, as the menu bar definition saved it
struct OpenMenu {
    /// The offset of the menu's entry in the menu list
    list_offset: Address,
    bounds: Rect,
    /// The top of the first item
    top: i16,
}

/// More menus than a menu bar could have: a longer list is taken for a
/// corrupt one.
const MAX_MENUS: Address = 256;
/// The largest MenuInfo read
const MAX_MENU_INFO: u32 = 64 * 1024;

/// Reads the menu bar of the Classic Mac OS Menu Manager: the menus of the
/// current application, with their items.
///
/// `read` reads a byte of memory at a logical address. Returns `None` if
/// anything the menu list refers to can't be read, or if it doesn't hold
/// together. Pop-up menus aren't read.
pub fn read_menu_bar(read: impl FnMut(Address) -> Option<u8>) -> Option<MenuBar> {
    use menu_list::*;

    let mut guest = Guest::new(read)?;
    let application = guest.application()?;
    let height = guest.i16(lowmem::MBAR_HEIGHT)?;
    let list_handle = guest.ptr(lowmem::MENU_LIST)?;
    let list = guest.deref(list_handle)?;

    let last_menu = guest.u16(list.wrapping_add(LAST_MENU))?;
    let last_right = guest.i16(list.wrapping_add(LAST_RIGHT))?;
    let last_menu = Address::from(last_menu);
    if last_menu % ENTRY_LEN != 0 || last_menu / ENTRY_LEN > MAX_MENUS {
        return None;
    }

    let count = last_menu / ENTRY_LEN;
    let mut entries = Vec::with_capacity(count as usize);
    for i in 0..count {
        let entry = list.wrapping_add(FIRST_ENTRY + i * ENTRY_LEN);
        let handle = guest.ptr(entry)?;
        let left = guest.i16(entry.wrapping_add(ENTRY_MENU_LEFT))?;
        entries.push((handle, left));
    }

    // The right edge of the menu bar, past which the titles at its right end
    let screen_right = guest
        .region_bounds(lowmem::GRAY_RGN)?
        .map_or(last_right, |r| r.right);

    let mut menus = Vec::with_capacity(entries.len());
    for (i, &(handle, left)) in entries.iter().enumerate() {
        // A title ends where the next one starts, unless it is the last of
        // those laid out from the left, or the last of those at the right
        let next = entries.get(i + 1).map(|&(_, l)| l).filter(|&l| l > left);
        let right = match next {
            Some(next) if left >= last_right || next <= last_right => next,
            _ if left < last_right => last_right,
            _ => screen_right,
        };
        let title_bounds = Rect {
            top: 0,
            left,
            bottom: height,
            right,
        };
        let info = guest.handle_bytes(handle, MAX_MENU_INFO)?;
        menus.push(parse_menu(handle, &info, title_bounds)?);
    }

    // The hierarchical menus are the entries after the menu bar's, to the end
    // of the list, whose size is the size of its block. A menu that can't be
    // read is not one, and is passed over.
    let list_size = guest.handle_size(list_handle).unwrap_or(0);
    let mut submenus: Vec<Menu> = Vec::new();
    // Where each is in the menu list, to find it among the menus pulled down
    let mut submenu_entries: Vec<Address> = Vec::new();
    for i in count..MAX_MENUS {
        let entry = FIRST_ENTRY + i * ENTRY_LEN;
        if entry + ENTRY_LEN > list_size {
            break;
        }
        // An entry that isn't a menu is skipped: System 7 leaves one (a word
        // that is a count, and zeros) before the first of the hierarchical menus
        let Some(menu) = guest
            .ptr(list.wrapping_add(entry))
            .filter(|&h| h != 0)
            .and_then(|handle| {
                let info = guest.handle_bytes(handle, MAX_MENU_INFO)?;
                parse_menu(handle, &info, Rect::default())
            })
        else {
            continue;
        };
        if !submenus.iter().any(|m| m.id == menu.id) {
            submenus.push(menu);
            submenu_entries.push(entry);
        }
    }

    let (open, item_rect) = read_open_menus(&mut guest)?;
    // The menu and item under the mouse
    let under_mouse = (
        guest.i16(lowmem::MENU_DISABLE)?,
        guest.i16(lowmem::MENU_DISABLE.wrapping_add(2))?,
    );
    let deepest = open.last().map(|o| o.list_offset);
    for open in &open {
        if open.list_offset < FIRST_ENTRY || open.list_offset % ENTRY_LEN != 0 {
            continue;
        }
        let index = (open.list_offset - FIRST_ENTRY) / ENTRY_LEN;
        // One of the menu bar's, or a hierarchical menu: a submenu pulled down
        let menu = if index < count {
            menus.get_mut(index as usize)
        } else {
            submenu_entries
                .iter()
                .position(|&entry| entry == open.list_offset)
                .and_then(|at| submenus.get_mut(at))
        };
        let Some(menu) = menu else {
            continue;
        };
        let info = guest.deref(menu.handle)?;
        let height = guest.i16(info.wrapping_add(menu_info::MENU_HEIGHT as Address))?;
        let count = menu.items.len() as i16;
        let uniform = count > 0
            && height > 0
            && height % count == 0
            && menu.items.iter().all(|i| i.icon == 0);
        menu.open = Some(open.bounds);
        // The top of the first item: above the menu if it is scrolled. A top
        // that can't be one, because the menu from there doesn't reach the
        // bottom of what is shown (a hierarchical menu's can be 0), is
        // replaced by the top of the menu, which is where an unscrolled menu's
        // first item is.
        let first_top = if open.top <= open.bounds.top
            && i32::from(open.top) + i32::from(height) >= i32::from(open.bounds.bottom)
        {
            open.top
        } else {
            open.bounds.top
        };
        for item in &mut menu.items {
            item.highlighted = (menu.id, item.number) == under_mouse;
            item.bounds = if uniform {
                let item_height = height / count;
                let top = first_top + (item.number - 1) * item_height;
                Some(Rect {
                    top,
                    left: open.bounds.left,
                    bottom: top + item_height,
                    right: open.bounds.right,
                })
            } else if item.highlighted && deepest == Some(open.list_offset) {
                Some(item_rect)
            } else {
                None
            };
        }
    }

    Some(MenuBar {
        application,
        height,
        menus,
        submenus,
    })
}

/// The menus pulled down, outermost first, and the bounds of the item under
/// the mouse
fn read_open_menus<F: FnMut(Address) -> Option<u8>>(
    guest: &mut Guest<F>,
) -> Option<(Vec<OpenMenu>, Rect)> {
    use mb_save::*;

    let handle = guest.ptr(lowmem::MB_SAVE_LOC)?;
    // Before the menu bar is first drawn
    let Some(save) = guest.deref(handle) else {
        return Some((vec![], Rect::default()));
    };
    let last = Address::from(guest.u16(save.wrapping_add(LAST_MB_SAVE))?);
    if last % ENTRY_LEN != 0 || last / ENTRY_LEN > MAX_ENTRIES {
        return None;
    }
    let item_rect = guest.rect(save.wrapping_add(MB_ITEM_RECT))?;
    let mut open = Vec::new();
    for offset in (ENTRY_LEN..=last).step_by(ENTRY_LEN as usize) {
        let entry = save.wrapping_add(offset);
        open.push(OpenMenu {
            list_offset: Address::from(guest.u16(entry.wrapping_add(MB_ML_OFFSET))?),
            bounds: guest.rect(entry.wrapping_add(MB_RECT_SAVE))?,
            top: guest.i16(entry.wrapping_add(MB_TOP_SCROLL))?,
        });
    }
    Some((open, item_rect))
}

fn parse_menu(handle: Address, info: &[u8], title_bounds: Rect) -> Option<Menu> {
    use menu_info::*;

    let id = i16::from_be_bytes(info.get(MENU_ID..MENU_ID + 2)?.try_into().ok()?);
    let flags = u32::from_be_bytes(info.get(ENABLE_FLAGS..ENABLE_FLAGS + 4)?.try_into().ok()?);
    let (title, mut pos) = pstring_at(info, MENU_DATA)?;
    let icon_title =
        info.get(MENU_DATA..MENU_DATA + 2) == Some(&[ICON_TITLE_LEN as u8, ICON_TITLE][..]);

    let mut items = Vec::new();
    for number in 1.. {
        let len = *info.get(pos)?;
        if len == 0 {
            break;
        }
        let (text, end) = pstring_at(info, pos)?;
        let [icon, key, mark, style] = info.get(end..end + ITEM_ATTRIBUTES)?.try_into().ok()?;
        let submenu = key == H_MENU_CMD;
        items.push(MenuItem {
            number,
            text,
            enabled: number > FLAGGED_ITEMS || flags & (1 << number) != 0,
            // Codes below a space are the Menu Manager's, not keys
            key_equivalent: (key >= 0x20).then(|| menu_char(key)),
            mark: (!submenu && mark != 0).then(|| menu_char(mark)),
            submenu: submenu.then_some(mark),
            icon,
            style,
            bounds: None,
            highlighted: false,
        });
        pos = end + ITEM_ATTRIBUTES;
    }
    Some(Menu {
        handle,
        id,
        title: (!icon_title).then_some(title),
        title_bounds,
        enabled: flags & 1 != 0,
        open: None,
        items,
    })
}

/// The Pascal string at `pos` of `bytes`, with its characters as the system
/// font draws them in menus, and the position after it
fn pstring_at(bytes: &[u8], pos: usize) -> Option<(String, usize)> {
    let len = usize::from(*bytes.get(pos)?);
    let end = pos + 1 + len;
    let text = bytes
        .get(pos + 1..end)?
        .iter()
        .map(|&b| menu_char(b))
        .collect();
    Some((text, end))
}

/// A character as the system font draws it: its codes below a space hold the
/// symbols of menus
fn menu_char(byte: u8) -> char {
    match byte {
        0x11 => '\u{2318}', // commandMark
        0x12 => '\u{2713}', // checkMark
        0x13 => '\u{25C6}', // diamondMark
        0x14 => '\u{F8FF}', // appleMark
        _ => macroman_to_utf8(&[byte]).chars().next().unwrap_or('?'),
    }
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

    /// A relocatable block of a 32-bit zone at `block`, of `data`
    fn put_block(mem: &mut Memory, handle: u32, block: u32, data: &[u8]) {
        let physical = (12 + data.len() as u32 + 3) & !3;
        let correction = physical - 12 - data.len() as u32;
        put(mem, block - 12, &[0x80, 0, 0, correction as u8]);
        put(mem, block - 8, &physical.to_be_bytes());
        put(mem, block, data);
        put(mem, handle, &block.to_be_bytes());
    }

    /// A MenuInfo of `id`, `flags`, `title` and items of (text, icon, key,
    /// mark, style)
    fn menu_info(id: i16, flags: u32, title: &[u8], items: &[(&[u8], [u8; 4])]) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(&id.to_be_bytes());
        data.extend_from_slice(&[0; 8]);
        data.extend_from_slice(&flags.to_be_bytes());
        data.push(title.len() as u8);
        data.extend_from_slice(title);
        for (text, attributes) in items {
            data.push(text.len() as u8);
            data.extend_from_slice(text);
            data.extend_from_slice(attributes);
        }
        data.push(0);
        data
    }

    /// 32-bit mode, the Finder current, a menu bar of 20 pixels with the
    /// Apple menu and a File menu
    fn memory() -> Memory {
        let mut mem = HashMap::new();
        put(&mut mem, 0x0CB2, &[1]);
        put(&mut mem, 0x0910, b"\x06Finder");
        put(&mut mem, 0x0BAA, &20_i16.to_be_bytes());
        put(&mut mem, 0x0A1C, &0x1000_u32.to_be_bytes());
        // No desktop region, no menu bar definition state yet, and no menu
        // pulled down so far
        put(&mut mem, 0x09EE, &[0; 4]);
        put(&mut mem, 0x0B5C, &[0; 4]);
        put(&mut mem, 0x0B54, &[0xFF; 4]);

        let mut list = Vec::new();
        list.extend_from_slice(&12_u16.to_be_bytes());
        list.extend_from_slice(&80_i16.to_be_bytes());
        list.extend_from_slice(&[0, 0]);
        list.extend_from_slice(&0x1004_u32.to_be_bytes());
        list.extend_from_slice(&10_i16.to_be_bytes());
        list.extend_from_slice(&0x1008_u32.to_be_bytes());
        list.extend_from_slice(&40_i16.to_be_bytes());
        put_block(&mut mem, 0x1000, 0x2000, &list);

        let apple = menu_info(
            128,
            0b011,
            b"\x14",
            &[(b"About This Macintosh\xC9", [0; 4]), (b"-", [0; 4])],
        );
        put_block(&mut mem, 0x1004, 0x3000, &apple);
        let file = menu_info(
            129,
            0b1011,
            b"File",
            &[
                (b"New Folder", [0, b'N', 0, 0]),
                (b"Open", [0, b'O', 0x12, 1]),
                (b"Print", [0, b'P', 0, 0]),
                (b"Sharing", [0, 0x1B, 200, 0]),
            ],
        );
        put_block(&mut mem, 0x1008, 0x4000, &file);
        mem
    }

    fn menu_bar(mem: &Memory) -> Option<MenuBar> {
        read_menu_bar(|addr| mem.get(&addr).copied())
    }

    const fn title(left: i16, right: i16) -> Rect {
        Rect {
            top: 0,
            left,
            bottom: 20,
            right,
        }
    }

    fn item(number: i16, text: &str, enabled: bool) -> MenuItem {
        MenuItem {
            number,
            text: text.to_string(),
            enabled,
            key_equivalent: None,
            mark: None,
            submenu: None,
            icon: 0,
            style: 0,
            bounds: None,
            highlighted: false,
        }
    }

    #[test]
    fn menus_left_to_right() {
        let bar = menu_bar(&memory()).unwrap();
        assert_eq!(bar.application.as_deref(), Some("Finder"));
        assert_eq!(bar.height, 20);
        assert_eq!(
            bar.menus,
            vec![
                Menu {
                    handle: 0x1004,
                    id: 128,
                    title: Some("\u{F8FF}".to_string()),
                    title_bounds: title(10, 40),
                    enabled: true,
                    open: None,
                    items: vec![item(1, "About This Macintosh…", true), item(2, "-", false),],
                },
                Menu {
                    handle: 0x1008,
                    id: 129,
                    title: Some("File".to_string()),
                    title_bounds: title(40, 80),
                    enabled: true,
                    open: None,
                    items: vec![
                        MenuItem {
                            key_equivalent: Some('N'),
                            ..item(1, "New Folder", true)
                        },
                        MenuItem {
                            key_equivalent: Some('O'),
                            mark: Some('\u{2713}'),
                            style: 1,
                            ..item(2, "Open", false)
                        },
                        MenuItem {
                            key_equivalent: Some('P'),
                            ..item(3, "Print", true)
                        },
                        MenuItem {
                            submenu: Some(200),
                            ..item(4, "Sharing", false)
                        },
                    ],
                },
            ]
        );
        assert!(bar.menus[0].items[1].is_separator());
        assert!(!bar.menus[1].items[1].is_separator());
        assert_eq!(bar.menus[1].system_menu(), None);
    }

    /// System 7's Help and Application menus after File, at the right of a
    /// screen 640 pixels wide
    fn system_7_memory() -> Memory {
        let mut mem = memory();
        let mut list = Vec::new();
        list.extend_from_slice(&24_u16.to_be_bytes());
        list.extend_from_slice(&80_i16.to_be_bytes());
        list.extend_from_slice(&[0, 0]);
        for (handle, left) in [
            (0x1004_u32, 10_i16),
            (0x1008, 40),
            (0x100C, 573),
            (0x1010, 601),
        ] {
            list.extend_from_slice(&handle.to_be_bytes());
            list.extend_from_slice(&left.to_be_bytes());
        }
        put_block(&mut mem, 0x1000, 0x2000, &list);
        let icon = [1, 0, 0x12, 0x34, 0x56];
        let help = menu_info(-16490, 1, &icon, &[(b"Show Balloons", [0; 4])]);
        put_block(&mut mem, 0x100C, 0x5000, &help);
        let app = menu_info(-16489, 1, &icon, &[(b"-", [0; 4])]);
        put_block(&mut mem, 0x1010, 0x6000, &app);
        put(&mut mem, 0x09EE, &0x1014_u32.to_be_bytes());
        put_block(
            &mut mem,
            0x1014,
            0x7000,
            &[0, 10, 0, 0, 0, 0, 1, 224, 2, 128],
        );
        mem
    }

    #[test]
    fn system_7_menus_at_the_right() {
        let bar = menu_bar(&system_7_memory()).unwrap();
        let titles: Vec<_> = bar
            .menus
            .iter()
            .map(|m| (m.title.clone(), m.title_bounds))
            .collect();
        assert_eq!(
            titles,
            vec![
                (Some("\u{F8FF}".to_string()), title(10, 40)),
                (Some("File".to_string()), title(40, 80)),
                (None, title(573, 601)),
                (None, title(601, 640)),
            ]
        );
        assert_eq!(bar.menus[2].system_menu(), Some(SystemMenu::Help));
        assert_eq!(bar.menus[3].system_menu(), Some(SystemMenu::Application));
        assert!(bar.menus[3].items[0].is_separator());
    }

    /// The File menu of [`memory`] pulled down, 64 pixels high, with the
    /// mouse on Print
    fn open_memory() -> Memory {
        let mut mem = memory();
        put(&mut mem, 0x4004, &64_i16.to_be_bytes());
        put(&mut mem, 0x0B54, &[0, 129, 0, 3]);
        let mut save = vec![0; 56];
        save[0..2].copy_from_slice(&28_u16.to_be_bytes());
        for (i, v) in [52_i16, 40, 68, 150].iter().enumerate() {
            save[6 + 2 * i..8 + 2 * i].copy_from_slice(&v.to_be_bytes());
        }
        for (i, v) in [20_i16, 40, 84, 150].iter().enumerate() {
            save[28 + 2 * i..30 + 2 * i].copy_from_slice(&v.to_be_bytes());
        }
        save[42..44].copy_from_slice(&12_u16.to_be_bytes());
        save[48..50].copy_from_slice(&20_i16.to_be_bytes());
        // mbBotScroll, then a reserved long that isn't the top
        save[50..52].copy_from_slice(&84_i16.to_be_bytes());
        save[52..56].copy_from_slice(&[0xAA; 4]);
        put(&mut mem, 0x0B5C, &0x1020_u32.to_be_bytes());
        put_block(&mut mem, 0x1020, 0x8000, &save);
        mem
    }

    const fn rect(top: i16, left: i16, bottom: i16, right: i16) -> Rect {
        Rect {
            top,
            left,
            bottom,
            right,
        }
    }

    #[test]
    fn closed() {
        let bar = menu_bar(&memory()).unwrap();
        assert!(!bar.is_open());
        assert!(
            bar.menus[1]
                .items
                .iter()
                .all(|i| i.bounds.is_none() && !i.highlighted)
        );
    }

    #[test]
    fn open_menu_items() {
        let bar = menu_bar(&open_memory()).unwrap();
        assert!(bar.is_open());
        assert_eq!(bar.menus[0].open, None);
        let file = &bar.menus[1];
        assert_eq!(file.open, Some(rect(20, 40, 84, 150)));
        let bounds: Vec<_> = file.items.iter().map(|i| i.bounds).collect();
        assert_eq!(
            bounds,
            vec![
                Some(rect(20, 40, 36, 150)),
                Some(rect(36, 40, 52, 150)),
                Some(rect(52, 40, 68, 150)),
                Some(rect(68, 40, 84, 150)),
            ]
        );
        let highlighted: Vec<_> = file.items.iter().map(|i| i.highlighted).collect();
        assert_eq!(highlighted, vec![false, false, true, false]);
    }

    #[test]
    fn scrolled_menu() {
        let mut mem = open_memory();
        // The menu is 100 pixels high and shown through 64, scrolled up by 16
        put(&mut mem, 0x4004, &100_i16.to_be_bytes());
        put(&mut mem, 0x8000 + 48, &4_i16.to_be_bytes());
        let file = &menu_bar(&mem).unwrap().menus[1];
        assert_eq!(file.items[0].bounds, Some(rect(4, 40, 29, 150)));
        assert_eq!(file.items[1].bounds, Some(rect(29, 40, 54, 150)));
    }

    #[test]
    fn a_top_that_cant_be_the_first_items_is_the_menus_top() {
        // A hierarchical menu's saved top can be 0, which is not where its
        // first item is: the menu from there doesn't reach the bottom of what is
        // shown. The first item is at the top of the menu.
        let mut mem = open_memory();
        put(&mut mem, 0x8000 + 48, &0_i16.to_be_bytes());
        let file = &menu_bar(&mem).unwrap().menus[1];
        assert_eq!(file.items[0].bounds, Some(rect(20, 40, 36, 150)));
    }

    #[test]
    fn items_of_other_heights() {
        let mut mem = open_memory();
        // An icon on New Folder
        let pos = 0x4000 + 14 + 5 + 11;
        put(&mut mem, pos, &[1]);
        let file = &menu_bar(&mem).unwrap().menus[1];
        let bounds: Vec<_> = file.items.iter().map(|i| i.bounds).collect();
        // Only the item under the mouse has bounds, saved by the menu bar
        // definition
        assert_eq!(bounds, vec![None, None, Some(rect(52, 40, 68, 150)), None]);
    }

    /// The File menu pulled down, with its submenu "Sharing" (ID 200) pulled
    /// down beside it, the mouse on the submenu's second item. The menu list
    /// has, after its two menus, the placeholder System 7 leaves and then the
    /// submenu.
    fn submenu_memory() -> Memory {
        let mut mem = open_memory();
        let mut list = Vec::new();
        list.extend_from_slice(&12_u16.to_be_bytes());
        list.extend_from_slice(&80_i16.to_be_bytes());
        list.extend_from_slice(&[0, 0]);
        list.extend_from_slice(&0x1004_u32.to_be_bytes());
        list.extend_from_slice(&10_i16.to_be_bytes());
        list.extend_from_slice(&0x1008_u32.to_be_bytes());
        list.extend_from_slice(&40_i16.to_be_bytes());
        // Not a menu: a word and zeros
        list.extend_from_slice(&[0, 6, 0, 0, 0, 0]);
        list.extend_from_slice(&0x100C_u32.to_be_bytes());
        list.extend_from_slice(&0_i16.to_be_bytes());
        put_block(&mut mem, 0x1000, 0x2000, &list);
        let sharing = menu_info(
            200,
            0b111,
            b"Sharing",
            &[(b"Add", [0; 4]), (b"Remove", [0; 4])],
        );
        put_block(&mut mem, 0x100C, 0x5000, &sharing);
        // Two menus pulled down: the File menu, then the submenu, which is the
        // entry at offset 24 of the list
        let mut save = vec![0; 84];
        save[0..2].copy_from_slice(&56_u16.to_be_bytes());
        for (i, v) in [52_i16, 150, 68, 230].iter().enumerate() {
            save[6 + 2 * i..8 + 2 * i].copy_from_slice(&v.to_be_bytes());
        }
        for (i, v) in [20_i16, 40, 84, 150].iter().enumerate() {
            save[28 + 2 * i..30 + 2 * i].copy_from_slice(&v.to_be_bytes());
        }
        save[42..44].copy_from_slice(&12_u16.to_be_bytes());
        save[48..50].copy_from_slice(&20_i16.to_be_bytes());
        for (i, v) in [30_i16, 150, 60, 230].iter().enumerate() {
            save[56 + 2 * i..58 + 2 * i].copy_from_slice(&v.to_be_bytes());
        }
        save[70..72].copy_from_slice(&24_u16.to_be_bytes());
        save[76..78].copy_from_slice(&30_i16.to_be_bytes());
        put_block(&mut mem, 0x1020, 0x8000, &save);
        // The mouse is on the submenu's second item
        put(&mut mem, 0x0B54, &[0, 200, 0, 2]);
        mem
    }

    #[test]
    fn hierarchical_menus_follow_the_menu_bars() {
        let mut mem = submenu_memory();
        // Nothing pulled down: no menu is open, and the submenu is read
        put(&mut mem, 0x0B5C, &[0; 4]);
        let bar = menu_bar(&mem).unwrap();
        assert_eq!(bar.menus.len(), 2);
        assert_eq!(bar.submenus.len(), 1);
        let sharing = &bar.submenus[0];
        assert_eq!(
            (sharing.id, sharing.title.as_deref()),
            (200, Some("Sharing"))
        );
        assert_eq!(
            sharing
                .items
                .iter()
                .map(|i| i.text.as_str())
                .collect::<Vec<_>>(),
            ["Add", "Remove"]
        );
        assert!(!bar.is_open());
    }

    #[test]
    fn a_submenu_pulled_down_has_its_bounds_and_item_under_the_mouse() {
        let bar = menu_bar(&submenu_memory()).unwrap();
        assert!(bar.is_open());
        assert_eq!(bar.menus[1].open, Some(rect(20, 40, 84, 150)));
        let sharing = &bar.submenus[0];
        assert_eq!(sharing.open, Some(rect(30, 150, 60, 230)));
        assert!(!sharing.items[0].highlighted);
        assert!(sharing.items[1].highlighted);
        // The item under the mouse has its bounds from the menu bar's state
        assert_eq!(sharing.items[1].bounds, Some(rect(52, 150, 68, 230)));
    }

    #[test]
    fn submenu_pulled_down() {
        let mut mem = open_memory();
        // The menu pulled down is past the menu bar's: a submenu
        put(&mut mem, 0x8000 + 42, &30_u16.to_be_bytes());
        let bar = menu_bar(&mem).unwrap();
        assert!(!bar.is_open());
    }

    #[test]
    fn misaligned_save_state() {
        let mut mem = open_memory();
        put(&mut mem, 0x8000, &27_u16.to_be_bytes());
        assert_eq!(menu_bar(&mem), None);
    }

    #[test]
    fn items_past_31_are_enabled() {
        let mut mem = memory();
        let items: Vec<(&[u8], [u8; 4])> = (0..33).map(|_| (&b"x"[..], [0; 4])).collect();
        put_block(
            &mut mem,
            0x1008,
            0x4000,
            &menu_info(129, 0, b"Many", &items),
        );
        let menu = &menu_bar(&mem).unwrap().menus[1];
        assert!(!menu.enabled);
        assert!(!menu.items[30].enabled);
        assert!(menu.items[31].enabled);
    }

    #[test]
    fn empty_menu_bar() {
        let mut mem = memory();
        put(&mut mem, 0x2000, &[0, 0]);
        assert_eq!(menu_bar(&mem).map(|b| b.menus), Some(vec![]));
    }

    #[test]
    fn misaligned_last_menu() {
        let mut mem = memory();
        put(&mut mem, 0x2000, &[0, 13]);
        assert_eq!(menu_bar(&mem), None);
    }

    #[test]
    fn unterminated_items() {
        let mut mem = memory();
        let mut file = menu_info(129, 0, b"File", &[(b"New", [0; 4])]);
        file.pop();
        put_block(&mut mem, 0x1008, 0x4000, &file);
        assert_eq!(menu_bar(&mem), None);
    }

    #[test]
    fn purged_menu() {
        let mut mem = memory();
        put(&mut mem, 0x1008, &[0; 4]);
        assert_eq!(menu_bar(&mem), None);
    }
}
