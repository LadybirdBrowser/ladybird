/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Turns the bytes that a terminal sends into input.

use super::keys::{KeyCode, Modifiers};

const ESCAPE: u8 = 0x1b;
const BRACKETED_PASTE_END: &[u8] = b"\x1b[201~";

/// A mouse button, or a set of them, with the bits of Web::UIEvents::MouseButton.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MouseButtons(pub u8);

impl MouseButtons {
    pub const NONE: Self = Self(0);
    pub const PRIMARY: Self = Self(1);
    pub const SECONDARY: Self = Self(2);
    pub const MIDDLE: Self = Self(4);
    pub const BACKWARD: Self = Self(8);
    pub const FORWARD: Self = Self(16);
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    pub fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseAction {
    Press(MouseButtons),
    Release(MouseButtons),
    Motion,
    /// The direction that it scrolls in: -1, 0 or 1 on each axis.
    Wheel(Point),
}

/// An SGR mouse report with pixel coordinates (modes 1006 and 1016), from the pane's top-left pixel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MouseReport {
    pub action: MouseAction,
    pub modifiers: Modifiers,
    pub position: Point,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum KeyPhase {
    #[default]
    Press,
    Repeat,
    Release,
}

/// A key, as the Kitty keyboard protocol reports it, or as legacy bytes do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyReport {
    pub key: KeyCode,
    /// The character of the key without Shift, as a key event carries it. Zero for keys without one, like arrows.
    pub code_point: u32,
    pub shifted_code_point: Option<u32>,
    pub modifiers: Modifiers,
    pub phase: KeyPhase,
    /// The first code point of the text that the key types.
    pub text_code_point: Option<u32>,
    /// Legacy encodings, such as plain bytes, report presses only, even from a terminal that reports releases.
    pub is_legacy_encoding: bool,
}

impl KeyReport {
    fn press((key, code_point): (KeyCode, u32)) -> Self {
        Self {
            key,
            code_point,
            shifted_code_point: None,
            modifiers: Modifiers::NONE,
            phase: KeyPhase::Press,
            text_code_point: None,
            is_legacy_encoding: false,
        }
    }

    fn legacy_press(key: (KeyCode, u32), modifiers: Modifiers) -> Self {
        Self {
            modifiers,
            is_legacy_encoding: true,
            ..Self::press(key)
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Input {
    Mouse(MouseReport),
    Key(KeyReport),
    Paste(String),
    FocusChange {
        has_focus: bool,
    },
    /// Sent to the pane's input as `ESC _ ladybird;<name>;<argument> ESC \`, which no key types.
    Command {
        name: String,
        argument: String,
    },
    GraphicsReply(String),
    KeyboardProtocolFlags(u32),
    PixelSizeReport(Size),
}

/// A chunk can end partway through a sequence. The rest is kept for the next chunk.
#[derive(Default)]
pub struct InputParser {
    pending: Vec<u8>,
    paste: Option<Vec<u8>>,
}

fn find(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes.windows(needle.len()).position(|window| window == needle)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

impl InputParser {
    pub fn parse(&mut self, chunk: &[u8]) -> Vec<Input> {
        let mut inputs = Vec::new();
        let mut bytes = std::mem::take(&mut self.pending);
        bytes.extend_from_slice(chunk);

        // Without the keyboard protocol, the Escape key arrives as a lone ESC. Anything else that starts with one
        // arrives with the rest of its sequence.
        if self.paste.is_none() && bytes == [ESCAPE] {
            let escape = (KeyCode::ESCAPE, ESCAPE.into());
            return vec![Input::Key(KeyReport::legacy_press(escape, Modifiers::NONE))];
        }

        let mut offset = 0;
        while offset < bytes.len()
            && let Some(consumed) = self.parse_one(&bytes[offset..], &mut inputs)
        {
            offset += consumed;
        }
        bytes.drain(..offset);
        self.pending = bytes;
        inputs
    }

    // Each of these returns how many bytes it consumed, or nothing when the sequence continues past the end of the
    // bytes.

    fn parse_one(&mut self, bytes: &[u8], inputs: &mut Vec<Input>) -> Option<usize> {
        if self.paste.is_some() {
            return self.parse_paste(bytes, inputs);
        }

        // Legacy Alt+key: the key, with ESC before it.
        let mut alt_count = 0;
        while bytes[alt_count] == ESCAPE && !matches!(bytes.get(alt_count + 1)?, b'[' | b'O' | b'_' | b']' | b'P') {
            alt_count += 1;
        }
        let first_input = inputs.len();
        let consumed = self.parse_without_alt(&bytes[alt_count..], inputs)?;
        if alt_count > 0 {
            for input in &mut inputs[first_input..] {
                if let Input::Key(key) = input {
                    key.modifiers = key.modifiers.with(Modifiers::ALT);
                    key.is_legacy_encoding = true;
                }
            }
        }
        Some(alt_count + consumed)
    }

    fn parse_paste(&mut self, bytes: &[u8], inputs: &mut Vec<Input>) -> Option<usize> {
        let mut paste = self.paste.take()?;
        if let Some(end) = find(bytes, BRACKETED_PASTE_END) {
            paste.extend_from_slice(&bytes[..end]);
            inputs.push(Input::Paste(text(&paste)));
            return Some(end + BRACKETED_PASTE_END.len());
        }

        // Keep what may be the start of the end marker for the next chunk.
        let kept = (1..BRACKETED_PASTE_END.len())
            .rev()
            .find(|&length| bytes.ends_with(&BRACKETED_PASTE_END[..length]))
            .unwrap_or(0);
        let consumed = bytes.len() - kept;
        paste.extend_from_slice(&bytes[..consumed]);
        self.paste = Some(paste);
        (consumed > 0).then_some(consumed)
    }

    fn parse_without_alt(&mut self, bytes: &[u8], inputs: &mut Vec<Input>) -> Option<usize> {
        if bytes[0] != ESCAPE {
            return parse_legacy_character(bytes, inputs);
        }
        match bytes[1] {
            b'[' => self.parse_control_sequence(bytes, inputs),
            b'O' => {
                let key = match *bytes.get(2)? {
                    b'R' => Some(KeyCode::F3),
                    letter => KeyCode::of_letter(letter),
                };
                inputs.extend(key.map(|key| Input::Key(KeyReport::legacy_press((key, 0), Modifiers::NONE))));
                Some(3)
            }
            b'_' => {
                let end = 2 + find(&bytes[2..], b"\x1b\\")?;
                let body = &bytes[2..end];
                if let Some(reply) = body.strip_prefix(b"G") {
                    inputs.push(Input::GraphicsReply(text(reply)));
                } else if let Some(command) = body.strip_prefix(b"ladybird;") {
                    let command = text(command);
                    let (name, argument) = command.split_once(';').unwrap_or((&command, ""));
                    inputs.push(Input::Command {
                        name: name.to_owned(),
                        argument: argument.to_owned(),
                    });
                }
                Some(end + 2)
            }
            // An OSC or DCS reply, which ends with BEL (OSC only) or ST.
            introducer => (2..bytes.len()).find_map(|index| match bytes[index] {
                0x07 if introducer == b']' => Some(index + 1),
                ESCAPE if bytes.get(index + 1) == Some(&b'\\') => Some(index + 2),
                _ => None,
            }),
        }
    }

    fn parse_control_sequence(&mut self, bytes: &[u8], inputs: &mut Vec<Input>) -> Option<usize> {
        let length_of_run = |start: usize, range: std::ops::RangeInclusive<u8>| {
            bytes[start..].iter().take_while(|byte| range.contains(byte)).count()
        };
        let parameters_end = 2 + length_of_run(2, 0x30..=0x3f);
        let final_index = parameters_end + length_of_run(parameters_end, 0x20..=0x2f);
        let final_byte = *bytes.get(final_index)?;

        let parameters = str::from_utf8(&bytes[2..parameters_end]).unwrap();
        let has_intermediates = parameters_end != final_index;
        if (0x40..=0x7e).contains(&final_byte) {
            if final_byte == b'~' && parameters == "200" {
                self.paste = Some(Vec::new());
            } else {
                inputs.extend(input_of_control_sequence(parameters, has_intermediates, final_byte));
            }
        }
        Some(final_index + 1)
    }
}

/// The input of a control sequence, or nothing for a reply to a query that this has no use for, such as DECRQM and
/// device attributes. The parameters have no characters but digits and `:;<=>?`.
fn input_of_control_sequence(parameters: &str, has_intermediates: bool, final_byte: u8) -> Option<Input> {
    if let Some(report) = parameters.strip_prefix('<')
        && matches!(final_byte, b'M' | b'm')
    {
        let mut fields = report.split(';').filter(|field| !field.is_empty());
        let (button_code, x, y) = (fields.next()?, fields.next()?, fields.next()?);
        if fields.next().is_some() {
            return None;
        }
        // Pixel coordinates count from one.
        let position = Point {
            x: x.parse::<i32>().ok()? - 1,
            y: y.parse::<i32>().ok()? - 1,
        };
        return mouse_report(button_code.parse().ok()?, position, final_byte == b'm').map(Input::Mouse);
    }

    if parameters.is_empty() && matches!(final_byte, b'I' | b'O') {
        return Some(Input::FocusChange {
            has_focus: final_byte == b'I',
        });
    }
    if has_intermediates {
        return None;
    }
    if let Some(flags) = parameters.strip_prefix('?')
        && final_byte == b'u'
    {
        return Some(Input::KeyboardProtocolFlags(flags.parse().unwrap_or(0)));
    }
    if parameters.starts_with(['?', '>', '=']) {
        return None;
    }

    let fields: Vec<&str> = parameters.split(';').collect();
    let mut key_numbers = fields[0].split(':').map(|number| number.parse::<u32>().ok());
    let key_number = key_numbers.next().flatten();
    let mut report = match final_byte {
        b't' => {
            let ["4", height, width] = fields[..] else {
                return None;
            };
            return Some(Input::PixelSizeReport(Size {
                width: width.parse().ok()?,
                height: height.parse().ok()?,
            }));
        }
        b'u' => KeyReport {
            shifted_code_point: key_numbers.next().flatten(),
            text_code_point: fields
                .get(2)
                .and_then(|text| text.split(':').find_map(|code_point| code_point.parse().ok())),
            ..KeyReport::press(KeyCode::of_number(key_number?)?)
        },
        b'~' => KeyReport::press((KeyCode::of_tilde_number(fields[0].parse().ok()?)?, 0)),
        letter => KeyReport::press((KeyCode::of_letter(letter)?, 0)),
    };

    // "<modifiers>[:<event type>]", where the modifiers are one more than their bits and the event type is 1 for a
    // press, 2 for a repeat and 3 for a release.
    let mut modifier_field = fields
        .get(1)
        .unwrap_or(&"")
        .split(':')
        .map(|number| number.parse::<u32>().ok());
    if let Some(bits) = modifier_field
        .next()
        .flatten()
        .and_then(|modifiers| modifiers.checked_sub(1))
    {
        report.modifiers = Modifiers::from_terminal_bits(bits);
    }
    report.phase = match modifier_field.next().flatten() {
        Some(2) => KeyPhase::Repeat,
        Some(3) => KeyPhase::Release,
        _ => KeyPhase::Press,
    };
    Some(Input::Key(report))
}

fn mouse_report(button_code: u32, position: Point, is_release: bool) -> Option<MouseReport> {
    const MOTION_BIT: u32 = 32;
    const WHEEL_BIT: u32 = 64;
    const EXTRA_BUTTON_BIT: u32 = 128;

    let low_bits = button_code & 3;
    let action = if button_code & WHEEL_BIT != 0 {
        let step = if low_bits.is_multiple_of(2) { -1 } else { 1 };
        MouseAction::Wheel(if low_bits < 2 {
            Point { x: 0, y: step }
        } else {
            Point { x: step, y: 0 }
        })
    } else if button_code & MOTION_BIT != 0 {
        MouseAction::Motion
    } else {
        let button = match (button_code & EXTRA_BUTTON_BIT != 0, low_bits) {
            (false, 0) => MouseButtons::PRIMARY,
            (false, 1) => MouseButtons::MIDDLE,
            (false, 2) => MouseButtons::SECONDARY,
            (true, 0) => MouseButtons::BACKWARD,
            (true, 1) => MouseButtons::FORWARD,
            // Without the extra-button bit, 3 is a legacy release of no button in particular.
            _ => return None,
        };
        if is_release {
            MouseAction::Release(button)
        } else {
            MouseAction::Press(button)
        }
    };
    Some(MouseReport {
        action,
        modifiers: Modifiers::from_terminal_bits((button_code >> 2) & 7),
        position,
    })
}

/// Legacy bytes: UTF-8 text and control characters.
fn parse_legacy_character(bytes: &[u8], inputs: &mut Vec<Input>) -> Option<usize> {
    let length = match bytes[0].leading_ones() {
        length @ 2..=4 => length as usize,
        _ => 1,
    };
    let character = bytes.get(..length)?;
    let Some(code_point) = str::from_utf8(character)
        .ok()
        .and_then(|text| text.chars().next())
        .map(u32::from)
    else {
        return Some(length);
    };

    let control_key = match code_point {
        0x00 => Some(u32::from(b' ')),
        0x08..=0x0a | 0x0d => None,
        0x01..=0x1a => Some(u32::from(b'a') + code_point - 1),
        0x1c..=0x1f => Some(u32::from(b'\\') + code_point - 0x1c),
        _ => None,
    };
    let report = if let Some(character) = control_key {
        KeyCode::of_character(character).map(|key| KeyReport::legacy_press((key, character), Modifiers::CONTROL))
    } else {
        let number = if code_point == 0x0a { 0x0d } else { code_point };
        KeyCode::of_number(number).map(|key| KeyReport {
            text_code_point: Some(code_point).filter(|&code_point| is_typed_character(code_point)),
            ..KeyReport::legacy_press(key, Modifiers::NONE)
        })
    };
    inputs.extend(report.map(Input::Key));
    Some(length)
}

pub fn is_typed_character(code_point: u32) -> bool {
    code_point >= 0x20 && code_point != 0x7f
}
