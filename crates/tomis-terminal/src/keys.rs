//! Turns key presses into the bytes a terminal program expects (xterm style).

use alacritty_terminal::term::TermMode;
use gpui_kit::{Keystroke, Modifiers, MouseButton};

/// The input for a key press, or `None` when it isn't meant for the terminal.
pub fn encode(keystroke: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let modifiers = &keystroke.modifiers;
    // Command on macOS and the Windows key belong to the app and the system.
    if modifiers.platform {
        return None;
    }
    if let Some(bytes) = special_key(&keystroke.key, modifiers, mode) {
        return Some(bytes);
    }
    // AltGr arrives as control+alt on Windows, along with the typed character.
    let typed = keystroke.key_char.as_deref().filter(|text| {
        !text.is_empty()
            && !text.chars().any(char::is_control)
            && modifiers.control == modifiers.alt
    });
    if let Some(text) = typed {
        return Some(text.as_bytes().to_vec());
    }
    if modifiers.control {
        let byte = control_byte(&keystroke.key)?;
        return Some(with_alt(vec![byte], modifiers));
    }
    let mut text = keystroke.key.clone();
    if text.chars().count() != 1 {
        text = keystroke.key_char.clone()?;
    } else if modifiers.shift {
        text = text.to_uppercase();
    }
    Some(with_alt(text.into_bytes(), modifiers))
}

/// Ctrl+Shift+V, or Command+V on macOS. Plain Ctrl+V belongs to the program.
pub fn is_paste(keystroke: &Keystroke) -> bool {
    let modifiers = &keystroke.modifiers;
    keystroke.key.eq_ignore_ascii_case("v")
        && if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control && modifiers.shift
        }
}

/// Ctrl+Shift+C, or Command+C on macOS. Plain Ctrl+C interrupts the program.
pub fn is_copy(keystroke: &Keystroke) -> bool {
    let modifiers = &keystroke.modifiers;
    keystroke.key.eq_ignore_ascii_case("c")
        && if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control && modifiers.shift
        }
}

/// What turning the wheel means to a program that fills the screen, or `None`
/// if it means scrolling through earlier output. Up for more than 0 lines.
pub fn encode_wheel(lines: i32, row: usize, column: usize, mode: TermMode) -> Option<Vec<u8>> {
    let count = lines.unsigned_abs() as usize;
    if mode.intersects(TermMode::MOUSE_MODE) {
        let button = if lines > 0 { 64 } else { 65 };
        Some(report(button, false, row, column, mode).repeat(count))
    } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
        let arrow: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
            (true, true) => b"\x1bOA",
            (true, false) => b"\x1b[A",
            (false, true) => b"\x1bOB",
            (false, false) => b"\x1b[B",
        };
        Some(arrow.repeat(count))
    } else {
        None
    }
}

/// What the pointer did, for a program that asked to be told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    Pressed(MouseButton),
    Released(MouseButton),
    /// With the button that's held down, if any.
    Moved(Option<MouseButton>),
}

/// Whether the program wants to hear of this. It only counts buttons it can
/// tell apart, and not every program follows the pointer.
pub fn wants_pointer(pointer: Pointer, mode: TermMode) -> bool {
    match pointer {
        Pointer::Pressed(button) | Pointer::Released(button) => {
            mode.intersects(TermMode::MOUSE_MODE) && button_number(button).is_some()
        }
        Pointer::Moved(Some(button)) => {
            mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
                && button_number(button).is_some()
        }
        Pointer::Moved(None) => mode.contains(TermMode::MOUSE_MOTION),
    }
}

/// Tells a program what the pointer did, and where. Ask [`wants_pointer`]
/// first.
pub fn encode_pointer(
    pointer: Pointer,
    modifiers: &Modifiers,
    row: usize,
    column: usize,
    mode: TermMode,
) -> Vec<u8> {
    // The number that stands for no button.
    const NONE: u8 = 3;
    let number = |button| button_number(button).unwrap_or(NONE);
    let (button, released) = match pointer {
        Pointer::Pressed(button) => (number(button), false),
        Pointer::Released(button) => (number(button), true),
        Pointer::Moved(button) => (button.map_or(NONE, number) + 32, false),
    };
    let held = [
        (modifiers.shift, 4),
        (modifiers.alt, 8),
        (modifiers.control, 16),
    ];
    let held: u8 = held
        .iter()
        .filter(|(held, _)| *held)
        .map(|(_, bit)| bit)
        .sum();
    // Only the new form says which button was let go.
    let button = if released && !mode.contains(TermMode::SGR_MOUSE) {
        NONE
    } else {
        button
    };
    report(button + held, released, row, column, mode)
}

fn button_number(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        _ => None,
    }
}

/// A mouse report in the form the program asked for. The place is counted from
/// zero.
fn report(button: u8, released: bool, row: usize, column: usize, mode: TermMode) -> Vec<u8> {
    let (row, column) = (row + 1, column + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if released { 'm' } else { 'M' };
        return format!("\x1b[<{button};{column};{row}{end}").into_bytes();
    }
    let mut report = vec![0x1b, b'[', b'M', button + 32];
    for number in [column, row] {
        if mode.contains(TermMode::UTF8_MOUSE) {
            // As a character, which has room for 2015.
            let number = u32::try_from(number + 32).unwrap_or(u32::MAX).min(0x7ff);
            let character = char::from_u32(number).unwrap_or(' ');
            report.extend(character.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            // The old form has a byte for each number and ends at 223.
            report.push(u8::try_from(number + 32).unwrap_or(u8::MAX));
        }
    }
    report
}

/// Wraps pasted text when the program asked to tell it apart from typing.
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    // A pasted escape could end the wrapping early and run as typed commands.
    let text = text.replace('\x1b', "");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

fn special_key(key: &str, modifiers: &Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let bytes: &[u8] = match key {
        "enter" => b"\r",
        "escape" => b"\x1b",
        "tab" if modifiers.shift => b"\x1b[Z",
        "tab" => b"\t",
        "backspace" if modifiers.control => b"\x08",
        "backspace" => b"\x7f",
        "space" if modifiers.control => b"\0",
        "space" => b" ",
        _ => return cursor_key(key, modifiers, mode),
    };
    Some(with_alt(bytes.to_vec(), modifiers))
}

fn cursor_key(key: &str, modifiers: &Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    /// How a key is written: `CSI letter`, `SS3 letter` or `CSI number ~`.
    enum Form {
        Cursor(char),
        Function(char),
        Numbered(u8),
    }
    let form = match key {
        "up" => Form::Cursor('A'),
        "down" => Form::Cursor('B'),
        "right" => Form::Cursor('C'),
        "left" => Form::Cursor('D'),
        "end" => Form::Cursor('F'),
        "home" => Form::Cursor('H'),
        "insert" => Form::Numbered(2),
        "delete" => Form::Numbered(3),
        "pageup" => Form::Numbered(5),
        "pagedown" => Form::Numbered(6),
        "f1" => Form::Function('P'),
        "f2" => Form::Function('Q'),
        "f3" => Form::Function('R'),
        "f4" => Form::Function('S'),
        "f5" => Form::Numbered(15),
        "f6" => Form::Numbered(17),
        "f7" => Form::Numbered(18),
        "f8" => Form::Numbered(19),
        "f9" => Form::Numbered(20),
        "f10" => Form::Numbered(21),
        "f11" => Form::Numbered(23),
        "f12" => Form::Numbered(24),
        _ => return None,
    };
    let modifier = 1
        + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control);
    let text = match form {
        Form::Cursor(letter) | Form::Function(letter) if modifier > 1 => {
            format!("\x1b[1;{modifier}{letter}")
        }
        Form::Numbered(number) if modifier > 1 => format!("\x1b[{number};{modifier}~"),
        Form::Cursor(letter) if mode.contains(TermMode::APP_CURSOR) => format!("\x1bO{letter}"),
        Form::Cursor(letter) => format!("\x1b[{letter}"),
        Form::Function(letter) => format!("\x1bO{letter}"),
        Form::Numbered(number) => format!("\x1b[{number}~"),
    };
    Some(text.into_bytes())
}

fn control_byte(key: &str) -> Option<u8> {
    let mut chars = key.chars();
    let (key, None) = (chars.next()?, chars.next()) else {
        return None;
    };
    match key.to_ascii_lowercase() {
        key @ 'a'..='z' => Some(key as u8 - b'a' + 1),
        '@' | '2' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '/' | '7' => Some(0x1f),
        '8' => Some(0x7f),
        _ => None,
    }
}

fn with_alt(mut bytes: Vec<u8>, modifiers: &Modifiers) -> Vec<u8> {
    if modifiers.alt {
        bytes.insert(0, 0x1b);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(source: &'static str) -> Vec<u8> {
        key_in(source, TermMode::empty())
    }

    fn key_in(source: &'static str, mode: TermMode) -> Vec<u8> {
        let keystroke = Keystroke::parse(source).expect("valid keystroke");
        encode(&keystroke, mode).expect("terminal input")
    }

    #[test]
    fn control_keys() {
        assert_eq!(key("ctrl-c"), b"\x03");
        assert_eq!(key("ctrl-d"), b"\x04");
        assert_eq!(key("ctrl-["), b"\x1b");
        assert_eq!(key("ctrl-space"), b"\0");
        assert_eq!(key("ctrl-alt-c"), b"\x1b\x03");
    }

    #[test]
    fn editing_keys() {
        assert_eq!(key("enter"), b"\r");
        assert_eq!(key("backspace"), b"\x7f");
        assert_eq!(key("alt-backspace"), b"\x1b\x7f");
        assert_eq!(key("shift-tab"), b"\x1b[Z");
        assert_eq!(key("delete"), b"\x1b[3~");
        assert_eq!(key("ctrl-delete"), b"\x1b[3;5~");
    }

    #[test]
    fn arrows_follow_the_cursor_key_mode() {
        assert_eq!(key("up"), b"\x1b[A");
        assert_eq!(key_in("up", TermMode::APP_CURSOR), b"\x1bOA");
        assert_eq!(key_in("ctrl-right", TermMode::APP_CURSOR), b"\x1b[1;5C");
    }

    #[test]
    fn typed_characters() {
        assert_eq!(key("a"), b"a");
        assert_eq!(key("alt-b"), b"\x1bb");
        let typed = |key: &str, text: &str, modifiers| Keystroke {
            modifiers,
            key: key.into(),
            key_char: Some(text.into()),
        };
        let shifted = typed("1", "!", Modifiers::shift());
        assert_eq!(encode(&shifted, TermMode::empty()), Some(b"!".to_vec()));
        let alt_gr = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        let at_sign = typed("q", "@", alt_gr);
        assert_eq!(encode(&at_sign, TermMode::empty()), Some(b"@".to_vec()));
    }

    #[test]
    fn app_shortcuts_are_left_alone() {
        let keystroke = Keystroke::parse("cmd-c").expect("valid keystroke");
        assert_eq!(encode(&keystroke, TermMode::empty()), None);
    }

    #[test]
    fn the_wheel_reaches_programs_that_fill_the_screen() {
        let wheel = |lines, mode| encode_wheel(lines, 4, 9, mode);
        assert_eq!(wheel(1, TermMode::ALTERNATE_SCROLL), None);
        let pager = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(wheel(2, pager), Some(b"\x1b[A\x1b[A".to_vec()));
        assert_eq!(
            wheel(-1, pager | TermMode::APP_CURSOR),
            Some(b"\x1bOB".to_vec())
        );
        let mouse = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(
            wheel(-1, mouse | TermMode::SGR_MOUSE),
            Some(b"\x1b[<65;10;5M".to_vec())
        );
        assert_eq!(wheel(1, mouse), Some(b"\x1b[M`*%".to_vec()));
    }

    #[test]
    fn programs_hear_of_the_pointer_only_as_far_as_they_asked() {
        let (left, back) = (
            MouseButton::Left,
            MouseButton::Navigate(gpui_kit::NavigationDirection::Back),
        );
        let clicks = TermMode::MOUSE_REPORT_CLICK;
        assert!(!wants_pointer(Pointer::Pressed(left), TermMode::empty()));
        assert!(wants_pointer(Pointer::Pressed(left), clicks));
        assert!(wants_pointer(Pointer::Released(left), clicks));
        assert!(!wants_pointer(Pointer::Pressed(back), clicks));
        assert!(!wants_pointer(Pointer::Moved(Some(left)), clicks));
        assert!(wants_pointer(
            Pointer::Moved(Some(left)),
            TermMode::MOUSE_DRAG
        ));
        assert!(!wants_pointer(Pointer::Moved(None), TermMode::MOUSE_DRAG));
        assert!(wants_pointer(Pointer::Moved(None), TermMode::MOUSE_MOTION));
    }

    #[test]
    fn the_pointer_is_reported_in_the_form_that_was_asked_for() {
        let plain = Modifiers::default();
        let at =
            |pointer, modifiers: &Modifiers, mode| encode_pointer(pointer, modifiers, 4, 9, mode);
        let (left, right) = (MouseButton::Left, MouseButton::Right);
        let new = TermMode::SGR_MOUSE;
        assert_eq!(at(Pointer::Pressed(left), &plain, new), b"\x1b[<0;10;5M");
        assert_eq!(at(Pointer::Released(right), &plain, new), b"\x1b[<2;10;5m");
        assert_eq!(
            at(Pointer::Moved(Some(left)), &plain, new),
            b"\x1b[<32;10;5M"
        );
        assert_eq!(at(Pointer::Moved(None), &plain, new), b"\x1b[<35;10;5M");
        let control = Modifiers::control();
        assert_eq!(
            at(Pointer::Pressed(MouseButton::Middle), &control, new),
            b"\x1b[<17;10;5M"
        );
        let old = TermMode::empty();
        assert_eq!(at(Pointer::Pressed(right), &plain, old), b"\x1b[M\"*%");
        assert_eq!(at(Pointer::Released(right), &plain, old), b"\x1b[M#*%");
        // Too far for a byte, but not for a character.
        let far = |mode| encode_pointer(Pointer::Pressed(left), &plain, 0, 299, mode);
        assert_eq!(far(old), b"\x1b[M \xff!");
        assert_eq!(far(TermMode::UTF8_MOUSE), "\x1b[M \u{14c}!".as_bytes());
    }

    #[test]
    fn pasting_cannot_escape_its_brackets() {
        assert_eq!(
            encode_paste("a\x1b[201~\nb", TermMode::BRACKETED_PASTE),
            b"\x1b[200~a[201~\nb\x1b[201~"
        );
        assert_eq!(encode_paste("a\r\nb\n", TermMode::empty()), b"a\rb\r");
    }
}
