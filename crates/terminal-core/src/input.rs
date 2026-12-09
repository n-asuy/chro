//! Terminal input encoding kept independent from GPUI's platform events.

/// A key understood by the terminal protocol layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Character(String),
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Function(u8),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
    pub command: bool,
}

/// Encode a platform-neutral key using xterm-compatible sequences.
pub fn encode_key(key: &Key, modifiers: Modifiers, application_cursor: bool) -> Vec<u8> {
    if let Key::Character(text) = key {
        let mut bytes = if modifiers.control {
            control_character(text).unwrap_or_else(|| text.as_bytes().to_vec())
        } else {
            text.as_bytes().to_vec()
        };
        if modifiers.alt {
            bytes.insert(0, 0x1b);
        }
        return bytes;
    }

    let modifier = modifier_parameter(modifiers);
    let simple = match key {
        Key::Enter if modifiers.alt && !modifiers.control => Some(b"\x1b\r".as_slice()),
        Key::Enter if modifiers.shift && !modifiers.control => Some(b"\n".as_slice()),
        Key::Enter => Some(b"\r".as_slice()),
        Key::Backspace if modifiers.control && !modifiers.alt => Some(b"\x08".as_slice()),
        Key::Backspace if modifiers.alt => Some(b"\x1b\x7f".as_slice()),
        Key::Backspace => Some(b"\x7f".as_slice()),
        Key::Tab if modifiers.shift => Some(b"\x1b[Z".as_slice()),
        Key::Tab => Some(b"\t".as_slice()),
        Key::Escape => Some(b"\x1b".as_slice()),
        _ => None,
    };
    if let Some(simple) = simple {
        return simple.to_vec();
    }

    let final_byte = match key {
        Key::Up => Some('A'),
        Key::Down => Some('B'),
        Key::Right => Some('C'),
        Key::Left => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        _ => None,
    };
    if let Some(final_byte) = final_byte {
        if modifier == 1 && application_cursor {
            return format!("\x1bO{final_byte}").into_bytes();
        }
        if modifier == 1 {
            return format!("\x1b[{final_byte}").into_bytes();
        }
        return format!("\x1b[1;{modifier}{final_byte}").into_bytes();
    }

    let tilde_code = match key {
        Key::Insert => Some(2),
        Key::Delete => Some(3),
        Key::PageUp => Some(5),
        Key::PageDown => Some(6),
        Key::Function(number @ 5..=20) => function_tilde_code(*number),
        _ => None,
    };
    if let Some(code) = tilde_code {
        return if modifier == 1 {
            format!("\x1b[{code}~").into_bytes()
        } else {
            format!("\x1b[{code};{modifier}~").into_bytes()
        };
    }

    let function_final = match key {
        Key::Function(1) => Some('P'),
        Key::Function(2) => Some('Q'),
        Key::Function(3) => Some('R'),
        Key::Function(4) => Some('S'),
        _ => None,
    };
    function_final
        .map(|final_byte| {
            if modifier == 1 {
                format!("\x1bO{final_byte}").into_bytes()
            } else {
                format!("\x1b[1;{modifier}{final_byte}").into_bytes()
            }
        })
        .unwrap_or_default()
}

fn function_tilde_code(number: u8) -> Option<u8> {
    const CODES: [u8; 16] = [
        15, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29, 31, 32, 33, 34,
    ];
    CODES.get(usize::from(number.checked_sub(5)?)).copied()
}

fn modifier_parameter(modifiers: Modifiers) -> u8 {
    1 + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control)
        + 8 * u8::from(modifiers.command)
}

fn control_character(text: &str) -> Option<Vec<u8>> {
    let mut chars = text.chars();
    let character = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let byte = match character.to_ascii_uppercase() {
        '@' | ' ' | '2' => 0,
        'A'..='Z' => character.to_ascii_uppercase() as u8 - b'A' + 1,
        '[' | '3' => 27,
        '\\' | '4' => 28,
        ']' | '5' => 29,
        '^' | '6' => 30,
        '_' | '7' => 31,
        '?' | '8' => 127,
        _ => return None,
    };
    Some(vec![byte])
}

pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    // Clipboard text is untrusted. In bracketed-paste mode an embedded ESC
    // could spell the terminator (`ESC [ 201 ~`) and turn the rest of the
    // clipboard into live terminal input. Strip C0/C1 controls other than the
    // whitespace users can legitimately paste before adding our own framing.
    let sanitized: String = text
        .chars()
        .filter(|character| {
            matches!(character, '\n' | '\r' | '\t')
                || (!character.is_control() && !matches!(*character as u32, 0x80..=0x9f))
        })
        .collect();
    let normalized = sanitized.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        [
            b"\x1b[200~".as_slice(),
            normalized.as_bytes(),
            b"\x1b[201~".as_slice(),
        ]
        .concat()
    } else {
        normalized.into_bytes()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    /// SGR any-motion report with no button held.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseEventKind {
    Press,
    Release,
    Move,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseEvent {
    pub kind: MouseEventKind,
    pub button: MouseButton,
    /// Zero-based terminal column.
    pub column: u16,
    /// Zero-based terminal row.
    pub row: u16,
    pub modifiers: Modifiers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseProtocol {
    /// Original X10 byte coordinates (DECSET 1000/1002/1003).
    Normal,
    /// UTF-8 extended coordinates (DECSET 1005).
    Utf8,
    /// SGR decimal coordinates (DECSET 1006).
    Sgr,
}

/// Encode an SGR (1006) mouse event. Coordinates become the protocol's
/// one-based values and are never allowed to wrap at 223 cells.
pub fn encode_mouse(event: MouseEvent) -> Vec<u8> {
    encode_mouse_with_protocol(event, MouseProtocol::Sgr)
        .expect("SGR mouse coordinates are always representable")
}

/// Encode a mouse report using the protocol selected by the child process.
/// Legacy protocols return `None` outside their coordinate range rather than
/// wrapping and reporting a click in an unrelated cell.
pub fn encode_mouse_with_protocol(event: MouseEvent, protocol: MouseProtocol) -> Option<Vec<u8>> {
    let code = mouse_code(event);
    if protocol != MouseProtocol::Sgr {
        return encode_legacy_mouse(event, protocol, code);
    }
    let suffix = if matches!(event.kind, MouseEventKind::Release) {
        'm'
    } else {
        'M'
    };
    Some(
        format!(
            "\x1b[<{code};{};{}{suffix}",
            event.column.saturating_add(1),
            event.row.saturating_add(1)
        )
        .into_bytes(),
    )
}

fn mouse_code(event: MouseEvent) -> u8 {
    let mut code = match event.kind {
        MouseEventKind::WheelUp => 64,
        MouseEventKind::WheelDown => 65,
        _ => match event.button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            MouseButton::None => 3,
        },
    };
    if event.modifiers.shift {
        code += 4;
    }
    if event.modifiers.alt {
        code += 8;
    }
    if event.modifiers.control {
        code += 16;
    }
    if matches!(event.kind, MouseEventKind::Move) {
        code += 32;
    }
    code
}

fn encode_legacy_mouse(
    event: MouseEvent,
    protocol: MouseProtocol,
    mut code: u8,
) -> Option<Vec<u8>> {
    let maximum = match protocol {
        MouseProtocol::Normal => 223,
        MouseProtocol::Utf8 => 2015,
        MouseProtocol::Sgr => unreachable!("SGR is encoded before the legacy path"),
    };
    if usize::from(event.column) >= maximum || usize::from(event.row) >= maximum {
        return None;
    }
    if matches!(event.kind, MouseEventKind::Release) {
        code = 3
            + 4 * u8::from(event.modifiers.shift)
            + 8 * u8::from(event.modifiers.alt)
            + 16 * u8::from(event.modifiers.control);
    }
    let mut bytes = vec![0x1b, b'[', b'M', code + 32];
    push_legacy_coordinate(&mut bytes, event.column, protocol);
    push_legacy_coordinate(&mut bytes, event.row, protocol);
    Some(bytes)
}

fn push_legacy_coordinate(bytes: &mut Vec<u8>, coordinate: u16, protocol: MouseProtocol) {
    let encoded = u32::from(coordinate) + 33;
    if protocol == MouseProtocol::Utf8 && encoded >= 128 {
        let character = char::from_u32(encoded).expect("UTF-8 mouse coordinate is a scalar");
        let mut buffer = [0; 4];
        bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
    } else {
        bytes.push(encoded as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_encoding_covers_control_modified_and_application_keys() {
        assert_eq!(
            encode_key(
                &Key::Character("c".into()),
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                false
            ),
            b"\x03"
        );
        assert_eq!(encode_key(&Key::Up, Modifiers::default(), true), b"\x1bOA");
        assert_eq!(
            encode_key(
                &Key::Left,
                Modifiers {
                    alt: true,
                    ..Default::default()
                },
                false
            ),
            b"\x1b[1;3D"
        );
        assert_eq!(
            encode_key(&Key::Function(12), Modifiers::default(), false),
            b"\x1b[24~"
        );
        assert_eq!(
            encode_key(&Key::Character("あ".into()), Modifiers::default(), false),
            "あ".as_bytes()
        );
    }

    #[test]
    fn key_encoding_conformance_covers_xterm_key_and_modifier_matrix() {
        let cases = [
            (Key::Enter, Modifiers::default(), false, b"\r".as_slice()),
            (
                Key::Enter,
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                false,
                b"\n",
            ),
            (
                Key::Enter,
                Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
                false,
                b"\x1b\r",
            ),
            (Key::Backspace, Modifiers::default(), false, b"\x7f"),
            (
                Key::Backspace,
                Modifiers {
                    control: true,
                    ..Modifiers::default()
                },
                false,
                b"\x08",
            ),
            (
                Key::Backspace,
                Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
                false,
                b"\x1b\x7f",
            ),
            (
                Key::Tab,
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                false,
                b"\x1b[Z",
            ),
            (Key::Home, Modifiers::default(), true, b"\x1bOH"),
            (Key::End, Modifiers::default(), false, b"\x1b[F"),
            (
                Key::Down,
                Modifiers {
                    shift: true,
                    control: true,
                    ..Modifiers::default()
                },
                false,
                b"\x1b[1;6B",
            ),
            (Key::Insert, Modifiers::default(), false, b"\x1b[2~"),
            (
                Key::Delete,
                Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
                false,
                b"\x1b[3;3~",
            ),
            (Key::PageUp, Modifiers::default(), false, b"\x1b[5~"),
            (Key::PageDown, Modifiers::default(), false, b"\x1b[6~"),
            (Key::Function(1), Modifiers::default(), false, b"\x1bOP"),
            (
                Key::Function(4),
                Modifiers {
                    control: true,
                    ..Modifiers::default()
                },
                false,
                b"\x1b[1;5S",
            ),
            (Key::Function(5), Modifiers::default(), false, b"\x1b[15~"),
            (Key::Function(12), Modifiers::default(), false, b"\x1b[24~"),
            (Key::Function(13), Modifiers::default(), false, b"\x1b[25~"),
            (Key::Function(20), Modifiers::default(), false, b"\x1b[34~"),
        ];
        for (key, modifiers, application_cursor, expected) in cases {
            assert_eq!(
                encode_key(&key, modifiers, application_cursor),
                expected,
                "failed case for {key:?} with {modifiers:?}"
            );
        }

        for (character, expected) in [
            ("2", 0),
            ("3", 27),
            ("4", 28),
            ("5", 29),
            ("6", 30),
            ("7", 31),
            ("8", 127),
            ("?", 127),
        ] {
            assert_eq!(
                encode_key(
                    &Key::Character(character.into()),
                    Modifiers {
                        control: true,
                        ..Modifiers::default()
                    },
                    false
                ),
                [expected]
            );
        }
        assert!(encode_key(&Key::Function(21), Modifiers::default(), false).is_empty());
    }

    #[test]
    fn paste_and_mouse_follow_xterm_protocols() {
        assert_eq!(
            encode_paste("one\ntwo", true),
            b"\x1b[200~one\rtwo\x1b[201~"
        );
        assert_eq!(
            encode_mouse(MouseEvent {
                kind: MouseEventKind::Press,
                button: MouseButton::Left,
                column: 4,
                row: 2,
                modifiers: Modifiers::default()
            }),
            b"\x1b[<0;5;3M"
        );
        assert_eq!(encode_paste("one\r\ntwo\nthree", false), b"one\rtwo\rthree");
        assert_eq!(
            encode_mouse(MouseEvent {
                kind: MouseEventKind::Release,
                button: MouseButton::Right,
                column: 0,
                row: 0,
                modifiers: Modifiers {
                    shift: true,
                    alt: true,
                    control: true,
                    command: false,
                },
            }),
            b"\x1b[<30;1;1m"
        );
        assert_eq!(
            encode_mouse(MouseEvent {
                kind: MouseEventKind::Move,
                button: MouseButton::None,
                column: u16::MAX,
                row: u16::MAX,
                modifiers: Modifiers::default(),
            }),
            b"\x1b[<35;65535;65535M"
        );
        assert_eq!(
            encode_mouse(MouseEvent {
                kind: MouseEventKind::WheelDown,
                button: MouseButton::None,
                column: 9,
                row: 4,
                modifiers: Modifiers::default(),
            }),
            b"\x1b[<65;10;5M"
        );

        let legacy_press = MouseEvent {
            kind: MouseEventKind::Press,
            button: MouseButton::Left,
            column: 4,
            row: 2,
            modifiers: Modifiers::default(),
        };
        assert_eq!(
            encode_mouse_with_protocol(legacy_press, MouseProtocol::Normal),
            Some(b"\x1b[M %\x23".to_vec())
        );
        assert_eq!(
            encode_mouse_with_protocol(
                MouseEvent {
                    column: 223,
                    ..legacy_press
                },
                MouseProtocol::Normal
            ),
            None
        );
        let utf8 = encode_mouse_with_protocol(
            MouseEvent {
                column: 95,
                ..legacy_press
            },
            MouseProtocol::Utf8,
        )
        .expect("UTF-8 extended mouse coordinate");
        assert_eq!(
            utf8,
            [b"\x1b[M ".as_slice(), "\u{80}".as_bytes(), b"\x23"].concat()
        );
    }

    #[test]
    fn paste_cannot_escape_bracketed_mode_with_clipboard_control_bytes() {
        let encoded = encode_paste("safe\x1b[201~rm -rf /\n\0\x07tail", true);

        assert_eq!(encoded, b"\x1b[200~safe[201~rm -rf /\rtail\x1b[201~");
        assert_eq!(
            encoded
                .windows(b"\x1b[201~".len())
                .filter(|window| *window == b"\x1b[201~")
                .count(),
            1,
            "only the encoder-owned terminator may survive"
        );
    }

    #[test]
    fn paste_preserves_unicode_tabs_and_line_breaks_while_removing_c1_controls() {
        assert_eq!(
            encode_paste("あ\tい\u{009b}う\n", false),
            "あ\tいう\r".as_bytes()
        );
    }
}
