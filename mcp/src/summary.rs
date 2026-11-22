//! What the guest shows, as compact JSON for a model to read: only what says
//! something, as a model reads every byte.
//!
//! Rectangles are `[left, top, right, bottom]` in global screen coordinates,
//! the order of x and y.

use serde_json::{Map, Value, json};
use snow_core::util::mac::{
    Control, ControlHilite, ControlKind, DialogItem, DialogItemKind, Menu, MenuBar, MenuItem, Rect,
    SystemMenu, Window, WindowKind, WindowList,
};

fn rect(r: Rect) -> Value {
    json!([r.left, r.top, r.right, r.bottom])
}

/// Text from the guest: the NULs that mark an icon item or a desk accessory
/// aren't text
fn text(s: &str) -> &str {
    s.trim_start_matches('\0').trim_end()
}

/// The windows front to back, of the application that is named
pub fn windows(list: &WindowList) -> Value {
    let mut front = true;
    let windows: Vec<Value> = list
        .windows
        .iter()
        .map(|w| {
            let is_front = front && w.visible;
            front &= !w.visible;
            window(w, is_front)
        })
        .collect();
    json!({"application": list.application, "windows": windows})
}

fn window(w: &Window, front: bool) -> Value {
    let mut o = Map::new();
    o.insert("title".into(), json!(text(&w.title)));
    o.insert(
        "kind".into(),
        json!(match w.kind {
            WindowKind::DeskAccessory(_) => "desk accessory",
            WindowKind::Dialog => "dialog",
            WindowKind::Application => "window",
            WindowKind::Other(_) => "other",
        }),
    );
    if !w.visible {
        o.insert("hidden".into(), json!(true));
        return Value::Object(o);
    }
    if front {
        o.insert("front".into(), json!(true));
    }
    if let Some(bounds) = w.content.or(w.structure) {
        o.insert("bounds".into(), rect(bounds));
    }
    if w.ref_con != 0 {
        o.insert("refCon".into(), json!(w.ref_con));
    }
    let controls: Vec<Value> = w
        .controls
        .iter()
        .filter(|c| c.visible)
        .map(control)
        .collect();
    if !controls.is_empty() {
        o.insert("controls".into(), json!(controls));
    }
    if let Some(dialog) = &w.dialog {
        let items: Vec<Value> = dialog
            .items
            .iter()
            .map(|i| dialog_item(i, dialog.default_item, dialog.edit_field, &w.controls))
            .collect();
        o.insert("items".into(), json!(items));
    }
    Value::Object(o)
}

/// What a control is, in the words dialog items use
fn control_kind(kind: ControlKind) -> &'static str {
    match kind {
        ControlKind::PushButton => "button",
        ControlKind::CheckBox => "checkbox",
        ControlKind::RadioButton => "radio",
        ControlKind::ScrollBar => "scrollbar",
        ControlKind::PopupMenu => "popup",
        ControlKind::Custom { .. } => "custom",
    }
}

fn control(c: &Control) -> Value {
    let mut o = Map::new();
    o.insert("kind".into(), json!(control_kind(c.kind)));
    if let ControlKind::Custom { cdef: Some(cdef) } = c.kind {
        o.insert("cdef".into(), json!(cdef));
    }
    o.insert("title".into(), json!(text(&c.title)));
    o.insert("bounds".into(), rect(c.bounds));
    match c.hilite {
        ControlHilite::Active => (),
        ControlHilite::Inactive => {
            o.insert("disabled".into(), json!(true));
        }
        ControlHilite::Part(part) => {
            o.insert("hilite".into(), json!(part));
        }
    }
    if c.value != 0 {
        o.insert("value".into(), json!(c.value));
    }
    if (c.min, c.max) != (0, 1) {
        o.insert("range".into(), json!([c.min, c.max]));
    }
    Value::Object(o)
}

fn dialog_item(
    i: &DialogItem,
    default_item: i16,
    edit_field: Option<i16>,
    controls: &[Control],
) -> Value {
    let mut o = Map::new();
    o.insert("n".into(), json!(i.number));
    o.insert("kind".into(), json!(item_kind(i.kind)));
    // A control item's text is its control's title
    let title = i
        .control
        .and_then(|handle| controls.iter().find(|c| c.handle == handle))
        .map(|c| c.title.as_str());
    if let Some(t) = i
        .text
        .as_deref()
        .or(title)
        .map(text)
        .filter(|t| !t.is_empty())
    {
        o.insert("text".into(), json!(t));
    }
    o.insert("bounds".into(), rect(i.bounds));
    if !i.enabled {
        o.insert("disabled".into(), json!(true));
    }
    if i.number == default_item {
        o.insert("default".into(), json!(true));
    }
    if edit_field == Some(i.number) {
        o.insert("editing".into(), json!(true));
    }
    Value::Object(o)
}

fn item_kind(kind: DialogItemKind) -> String {
    match kind {
        DialogItemKind::User => "user".into(),
        DialogItemKind::Help => "help".into(),
        DialogItemKind::Button => "button".into(),
        DialogItemKind::CheckBox => "checkbox".into(),
        DialogItemKind::RadioButton => "radio".into(),
        DialogItemKind::ResourceControl => "control".into(),
        DialogItemKind::StaticText => "text".into(),
        DialogItemKind::EditText => "edit".into(),
        DialogItemKind::Icon => "icon".into(),
        DialogItemKind::Picture => "picture".into(),
        DialogItemKind::Other(n) => format!("other{n}"),
    }
}

/// The menus left to right
pub fn menus(bar: &MenuBar) -> Value {
    let menus: Vec<Value> = bar.menus.iter().map(menu).collect();
    let mut o = json!({"application": bar.application, "menus": menus});
    if !bar.submenus.is_empty() {
        // The items with `submenu` open these, by their ID
        let submenus: Vec<Value> = bar
            .submenus
            .iter()
            .map(|m| {
                let mut v = menu(m);
                v["id"] = json!(m.id);
                v
            })
            .collect();
        o["submenus"] = json!(submenus);
    }
    o
}

fn menu(m: &Menu) -> Value {
    let mut o = Map::new();
    let title = match (m.system_menu(), m.title.as_deref()) {
        (Some(SystemMenu::Help), _) => "(help)".to_string(),
        (Some(SystemMenu::Application), _) => "(application)".to_string(),
        (None, Some("\u{F8FF}")) => "apple".to_string(),
        (None, Some(t)) => text(t).to_string(),
        (None, None) => String::new(),
    };
    o.insert("title".into(), json!(title));
    if !m.enabled {
        o.insert("disabled".into(), json!(true));
    }
    if m.open.is_some() {
        o.insert("open".into(), json!(true));
    }
    let items: Vec<Value> = m.items.iter().map(menu_item).collect();
    o.insert("items".into(), json!(items));
    Value::Object(o)
}

/// A plain item is its text; one with more to say is an object
fn menu_item(i: &MenuItem) -> Value {
    let plain = i.enabled && i.key_equivalent.is_none() && i.mark.is_none() && i.submenu.is_none();
    if plain && !i.highlighted {
        return json!(text(&i.text));
    }
    let mut o = Map::new();
    o.insert("text".into(), json!(text(&i.text)));
    if !i.enabled && !i.is_separator() {
        o.insert("disabled".into(), json!(true));
    }
    if let Some(key) = i.key_equivalent {
        o.insert("key".into(), json!(format!("Cmd-{key}")));
    }
    if let Some(mark) = i.mark {
        o.insert("mark".into(), json!(mark.to_string()));
    }
    if i.submenu.is_some() {
        o.insert("submenu".into(), json!(true));
    }
    if i.highlighted {
        o.insert("highlighted".into(), json!(true));
    }
    Value::Object(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rc(left: i16, top: i16, right: i16, bottom: i16) -> Rect {
        Rect {
            top,
            left,
            bottom,
            right,
        }
    }

    fn item(number: i16, text: &str) -> MenuItem {
        MenuItem {
            number,
            text: text.to_string(),
            enabled: true,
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
    fn plain_items_are_strings() {
        assert_eq!(menu_item(&item(1, "New  ")), json!("New"));
        assert_eq!(menu_item(&item(1, "\0\0Calculator")), json!("Calculator"));
    }

    #[test]
    fn items_with_more_to_say() {
        let mut i = item(1, "Open");
        i.key_equivalent = Some('O');
        assert_eq!(menu_item(&i), json!({"text": "Open", "key": "Cmd-O"}));
        let mut i = item(2, "Close");
        i.enabled = false;
        assert_eq!(menu_item(&i), json!({"text": "Close", "disabled": true}));
        let mut i = item(3, "-");
        i.enabled = false;
        assert_eq!(menu_item(&i), json!({"text": "-"}));
    }

    #[test]
    fn a_menu() {
        let m = Menu {
            handle: 0,
            id: 5,
            title: Some("\u{F8FF}".to_string()),
            title_bounds: rc(0, 0, 10, 20),
            enabled: true,
            open: Some(rc(0, 20, 100, 60)),
            items: vec![item(1, "About")],
        };
        assert_eq!(
            menu(&m),
            json!({"title": "apple", "open": true, "items": ["About"]})
        );
    }

    #[test]
    fn a_control_says_what_differs_from_the_usual() {
        let c = Control {
            handle: 1,
            kind: ControlKind::PushButton,
            title: "OK".into(),
            bounds: rc(1, 2, 3, 4),
            visible: true,
            hilite: ControlHilite::Inactive,
            value: 0,
            min: 0,
            max: 1,
            ref_con: 0,
        };
        assert_eq!(
            control(&c),
            json!({"kind": "button", "title": "OK", "bounds": [1, 2, 3, 4], "disabled": true})
        );
    }

    #[test]
    fn a_control_says_its_kind() {
        let mut c = Control {
            handle: 1,
            kind: ControlKind::CheckBox,
            title: "Sound".into(),
            bounds: rc(0, 0, 1, 1),
            visible: true,
            hilite: ControlHilite::Active,
            value: 1,
            min: 0,
            max: 1,
            ref_con: 0,
        };
        assert_eq!(control(&c)["kind"], "checkbox");
        c.kind = ControlKind::ScrollBar;
        assert_eq!(control(&c)["kind"], "scrollbar");
        c.kind = ControlKind::Custom { cdef: Some(128) };
        assert_eq!(
            (control(&c)["kind"].clone(), control(&c)["cdef"].clone()),
            (json!("custom"), json!(128))
        );
        c.kind = ControlKind::Custom { cdef: None };
        assert_eq!(control(&c).get("cdef"), None);
    }

    #[test]
    fn hidden_windows_are_short_and_one_is_in_front() {
        let w = |title: &str, visible| Window {
            ptr: 0,
            title: title.into(),
            kind: WindowKind::Dialog,
            visible,
            hilited: false,
            has_close_box: false,
            structure: None,
            content: Some(rc(0, 0, 5, 5)),
            ref_con: 0,
            controls: vec![],
            dialog: None,
        };
        let v = windows(&WindowList {
            application: Some("App".into()),
            windows: vec![w("a", false), w("b", true), w("c", true)],
        });
        assert_eq!(
            v["windows"][0],
            json!({"title": "a", "kind": "dialog", "hidden": true})
        );
        assert_eq!(v["windows"][1]["front"], true);
        assert!(v["windows"][2].get("front").is_none());
        assert_eq!(v["application"], "App");
    }
}
