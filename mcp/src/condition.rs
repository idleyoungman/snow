//! A condition on what the guest shows, to wait for: a window with a title, an
//! item in it, and what the item says.
//!
//! It says nothing of time. [`Condition::holds`] is a question about one
//! reading of the windows, and the driver asks it again until it is true or a
//! budget of cycles runs out.

use std::fmt;

use anyhow::{Context, Result, bail};
use serde_json::Value;
use snow_core::util::mac::WindowList;

use crate::driver::{Hit, clean_text, hits_in};

/// What to wait for. Only visible windows count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    /// The title of a window, ignoring case and trailing space; none for any
    window: Option<String>,
    /// The window's title only has to contain `window`
    contains: bool,
    /// A control's title, a dialog item's text, or `#<number>` for a dialog
    /// item by its number, as for `click_item`
    item: Option<String>,
    /// The item is a control with this value, or has the control of a dialog
    /// item: 1 for a ticked check box
    value: Option<i16>,
    /// The item's text, or its control's title, is this
    text: Option<String>,
    /// The condition is that the window or the item is not there
    absent: bool,
}

impl Condition {
    /// From the arguments of the `wait_for` tool
    pub fn from_args(args: &Value) -> Result<Self> {
        let string = |key: &str| {
            args.get(key)
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .with_context(|| format!("{key} is a string"))
                })
                .transpose()
        };
        let flag = |key: &str| args.get(key).and_then(Value::as_bool).unwrap_or(false);
        let value = args
            .get("value")
            .map(|v| {
                v.as_i64()
                    .and_then(|n| i16::try_from(n).ok())
                    .context("value is a number that a control can have")
            })
            .transpose()?;
        let condition = Self {
            window: string("window")?,
            contains: flag("contains"),
            item: string("item")?,
            value,
            text: string("text")?,
            absent: flag("absent"),
        };
        condition.check_makes_sense()?;
        Ok(condition)
    }

    fn check_makes_sense(&self) -> Result<()> {
        if self.window.is_none() && self.item.is_none() {
            bail!("give a window, an item, or both to wait for");
        }
        if self.contains && self.window.is_none() {
            bail!("contains is for the title of a window: give window");
        }
        if (self.value.is_some() || self.text.is_some()) && self.item.is_none() {
            bail!("value and text are of an item: give item");
        }
        if self.absent && (self.value.is_some() || self.text.is_some()) {
            bail!("absent waits for a window or an item to be gone, so it has no value or text");
        }
        Ok(())
    }

    fn title_matches(&self, title: &str, wanted: &str) -> bool {
        let title = clean_text(title).to_lowercase();
        let wanted = wanted.trim().to_lowercase();
        if self.contains {
            title.contains(&wanted)
        } else {
            title == wanted
        }
    }

    fn hit_matches(&self, hit: &Hit) -> bool {
        self.value.is_none_or(|v| hit.value == Some(v))
            && self.text.as_ref().is_none_or(|t| {
                hit.text
                    .as_deref()
                    .is_some_and(|h| clean_text(h).eq_ignore_ascii_case(t.trim()))
            })
    }

    /// Whether it is true of this reading of the windows
    pub fn holds(&self, list: &WindowList) -> bool {
        let mut windows = list.windows.iter().filter(|w| w.visible).filter(|w| {
            self.window
                .as_deref()
                .is_none_or(|wanted| self.title_matches(&w.title, wanted))
        });
        let there = match &self.item {
            None => windows.next().is_some(),
            Some(item) => windows.any(|w| hits_in(w, item).iter().any(|h| self.hit_matches(h))),
        };
        there != self.absent
    }
}

impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.absent {
            f.write_str("no ")?;
        }
        let mut parts = vec![];
        if let Some(item) = &self.item {
            parts.push(format!("item {item:?}"));
        }
        if let Some(v) = self.value {
            parts.push(format!("with value {v}"));
        }
        if let Some(t) = &self.text {
            parts.push(format!("with text {t:?}"));
        }
        if let Some(w) = &self.window {
            let how = if self.contains {
                "containing"
            } else {
                "titled"
            };
            parts.push(format!(
                "{}window {how} {w:?}",
                if self.item.is_some() { "in a " } else { "" }
            ));
        }
        f.write_str(&parts.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use snow_core::util::mac::{
        Control, ControlHilite, ControlKind, Dialog, DialogItem, DialogItemKind, Rect, Window,
        WindowKind,
    };

    const RECT: Rect = Rect {
        top: 0,
        left: 0,
        bottom: 10,
        right: 10,
    };

    fn control(handle: u32, title: &str, value: i16) -> Control {
        Control {
            handle,
            kind: ControlKind::CheckBox,
            title: title.into(),
            bounds: RECT,
            visible: true,
            hilite: ControlHilite::Active,
            value,
            min: 0,
            max: 1,
            ref_con: 0,
        }
    }

    fn window(title: &str, visible: bool) -> Window {
        Window {
            ptr: 0,
            title: title.into(),
            kind: WindowKind::Application,
            visible,
            hilited: false,
            has_close_box: true,
            structure: None,
            content: None,
            ref_con: 0,
            controls: vec![],
            dialog: None,
        }
    }

    /// A counter window with a check box that is ticked, and a dialog with an
    /// edit field "snow" and a radio button that isn't
    fn list() -> WindowList {
        let mut counter = window("Count: 3 - SNOW", true);
        counter.controls = vec![control(1, "Double step", 1)];
        let mut dialog = window("", true);
        dialog.kind = WindowKind::Dialog;
        dialog.controls = vec![control(2, "Shout", 0)];
        let item = |number, kind, text: Option<&str>, control| DialogItem {
            number,
            kind,
            enabled: true,
            bounds: RECT,
            text: text.map(str::to_owned),
            control,
        };
        dialog.dialog = Some(Dialog {
            items: vec![
                item(4, DialogItemKind::EditText, Some("snow"), None),
                item(5, DialogItemKind::RadioButton, None, Some(2)),
            ],
            default_item: 1,
            edit_field: Some(4),
        });
        WindowList {
            application: Some("LoopTest".into()),
            windows: vec![dialog, counter, window("Hidden", false)],
        }
    }

    fn cond(args: Value) -> Condition {
        Condition::from_args(&args).unwrap()
    }

    #[test]
    fn a_window_by_its_title() {
        let l = list();
        assert!(cond(json!({"window": "Count: 3 - SNOW"})).holds(&l));
        // Case and trailing space don't matter, the rest does
        assert!(cond(json!({"window": "count: 3 - snow "})).holds(&l));
        assert!(!cond(json!({"window": "Count: 3"})).holds(&l));
        assert!(cond(json!({"window": "Count: 3", "contains": true})).holds(&l));
        assert!(!cond(json!({"window": "Count: 30", "contains": true})).holds(&l));
    }

    #[test]
    fn a_hidden_window_isnt_there() {
        assert!(!cond(json!({"window": "Hidden"})).holds(&list()));
        assert!(cond(json!({"window": "Hidden", "absent": true})).holds(&list()));
    }

    #[test]
    fn absent_waits_for_it_to_go() {
        let l = list();
        assert!(!cond(json!({"window": "Count: 3 - SNOW", "absent": true})).holds(&l));
        assert!(cond(json!({"window": "Settings", "absent": true})).holds(&l));
        assert!(cond(json!({"item": "Nope", "absent": true})).holds(&l));
        assert!(!cond(json!({"item": "Shout", "absent": true})).holds(&l));
    }

    #[test]
    fn a_control_has_a_value() {
        let l = list();
        assert!(cond(json!({"item": "Double step", "value": 1})).holds(&l));
        assert!(!cond(json!({"item": "Double step", "value": 0})).holds(&l));
        assert!(cond(json!({"item": "Shout", "value": 0})).holds(&l));
        // In the window that has it
        assert!(
            cond(json!({"window": "Count: 3 - SNOW", "item": "Double step", "value": 1})).holds(&l)
        );
        assert!(!cond(json!({"window": "Settings", "item": "Double step", "value": 1})).holds(&l));
    }

    #[test]
    fn a_dialog_item_has_text_and_the_value_of_its_control() {
        let l = list();
        assert!(cond(json!({"item": "#4", "text": "snow"})).holds(&l));
        assert!(!cond(json!({"item": "#4", "text": "snowy"})).holds(&l));
        // The radio button is item 5 and has the control 2, "Shout", at 0
        assert!(cond(json!({"item": "#5", "value": 0})).holds(&l));
        assert!(!cond(json!({"item": "#5", "value": 1})).holds(&l));
        assert!(cond(json!({"item": "#5", "text": "Shout"})).holds(&l));
    }

    #[test]
    fn a_condition_says_what_it_waits_for() {
        let c = cond(json!({"window": "Count: 3", "contains": true, "item": "Shout", "value": 1}));
        assert_eq!(
            c.to_string(),
            "item \"Shout\" with value 1 in a window containing \"Count: 3\""
        );
        assert_eq!(
            cond(json!({"window": "Settings", "absent": true})).to_string(),
            "no window titled \"Settings\""
        );
    }

    #[test]
    fn conditions_that_make_no_sense_are_refused() {
        for args in [
            json!({}),
            json!({"contains": true, "item": "OK"}),
            json!({"window": "Count", "value": 1}),
            json!({"window": "Count", "text": "x"}),
            json!({"item": "OK", "absent": true, "value": 1}),
            json!({"item": "OK", "value": "one"}),
            json!({"item": "OK", "value": 100000}),
            json!({"window": 3}),
        ] {
            assert!(Condition::from_args(&args).is_err(), "{args}");
        }
    }
}
