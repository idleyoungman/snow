//! Typing text: the Snow universal (Apple Extended keyboard, ADB) scancode of a
//! character on a US layout.

/// Scancode of the Shift key
pub const SHIFT: u8 = 0x38;

/// Scancodes of keys by name, for the keys that aren't characters
pub fn named(name: &str) -> Option<u8> {
    Some(match name.to_ascii_lowercase().as_str() {
        "return" | "enter" => 0x24,
        "tab" => 0x30,
        "space" => 0x31,
        "delete" | "backspace" => 0x33,
        "escape" | "esc" => 0x35,
        "command" | "cmd" => 0x37,
        "shift" => SHIFT,
        "option" | "alt" => 0x3A,
        "control" | "ctrl" => 0x3B,
        "left" => 0x7B,
        "right" => 0x7C,
        "down" => 0x7D,
        "up" => 0x7E,
        _ => return None,
    })
}

/// The scancode of the key that types `c` and whether Shift is held for it.
/// None for a character no key of the layout types.
pub fn for_char(c: char) -> Option<(u8, bool)> {
    // Unshifted characters by key, then what the same key types with Shift
    const KEYS: &[(u8, char, char)] = &[
        (0x00, 'a', 'A'),
        (0x01, 's', 'S'),
        (0x02, 'd', 'D'),
        (0x03, 'f', 'F'),
        (0x04, 'h', 'H'),
        (0x05, 'g', 'G'),
        (0x06, 'z', 'Z'),
        (0x07, 'x', 'X'),
        (0x08, 'c', 'C'),
        (0x09, 'v', 'V'),
        (0x0B, 'b', 'B'),
        (0x0C, 'q', 'Q'),
        (0x0D, 'w', 'W'),
        (0x0E, 'e', 'E'),
        (0x0F, 'r', 'R'),
        (0x10, 'y', 'Y'),
        (0x11, 't', 'T'),
        (0x12, '1', '!'),
        (0x13, '2', '@'),
        (0x14, '3', '#'),
        (0x15, '4', '$'),
        (0x16, '6', '^'),
        (0x17, '5', '%'),
        (0x18, '=', '+'),
        (0x19, '9', '('),
        (0x1A, '7', '&'),
        (0x1B, '-', '_'),
        (0x1C, '8', '*'),
        (0x1D, '0', ')'),
        (0x1E, ']', '}'),
        (0x1F, 'o', 'O'),
        (0x20, 'u', 'U'),
        (0x21, '[', '{'),
        (0x22, 'i', 'I'),
        (0x23, 'p', 'P'),
        (0x25, 'l', 'L'),
        (0x26, 'j', 'J'),
        (0x27, '\'', '"'),
        (0x28, 'k', 'K'),
        (0x29, ';', ':'),
        (0x2A, '\\', '|'),
        (0x2B, ',', '<'),
        (0x2C, '/', '?'),
        (0x2D, 'n', 'N'),
        (0x2E, 'm', 'M'),
        (0x2F, '.', '>'),
    ];
    match c {
        '\n' | '\r' => return Some((0x24, false)),
        '\t' => return Some((0x30, false)),
        ' ' => return Some((0x31, false)),
        '`' => return Some((0x32, false)),
        '~' => return Some((0x32, true)),
        _ => (),
    }
    KEYS.iter().find_map(|&(code, plain, shifted)| {
        if c == plain {
            Some((code, false))
        } else if c == shifted {
            Some((code, true))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_digits() {
        assert_eq!(for_char('a'), Some((0x00, false)));
        assert_eq!(for_char('A'), Some((0x00, true)));
        assert_eq!(for_char('1'), Some((0x12, false)));
        assert_eq!(for_char('!'), Some((0x12, true)));
        assert_eq!(for_char('p'), Some((0x23, false)));
    }

    #[test]
    fn whitespace() {
        assert_eq!(for_char(' '), Some((0x31, false)));
        assert_eq!(for_char('\n'), Some((0x24, false)));
        assert_eq!(for_char('\t'), Some((0x30, false)));
    }

    #[test]
    fn untypable() {
        assert_eq!(for_char('é'), None);
    }

    #[test]
    fn every_ascii_graphic_character_has_a_key() {
        for c in ' '..='~' {
            assert!(for_char(c).is_some(), "{c:?}");
        }
    }

    #[test]
    fn a_key_has_one_character_per_shift_state() {
        let mut seen = std::collections::HashSet::new();
        for c in ' '..='~' {
            let key = for_char(c).unwrap();
            assert!(seen.insert(key), "{c:?} shares {key:?}");
        }
    }

    #[test]
    fn named_keys() {
        assert_eq!(named("Return"), Some(0x24));
        assert_eq!(named("cmd"), Some(0x37));
        assert_eq!(named("nope"), None);
    }
}
