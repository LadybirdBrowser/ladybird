/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The keys that a terminal reports, and what it calls them.

/// A key, with the value that Web::UIEvents::KeyCode has for it. TerminalWebView.cpp asserts that the two agree.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyCode(pub u8);

impl KeyCode {
    pub const BACKSPACE: Self = Self(0x08);
    pub const TAB: Self = Self(0x09);
    pub const RETURN: Self = Self(0x0d);
    pub const LEFT_SHIFT: Self = Self(0x10);
    pub const LEFT_CONTROL: Self = Self(0x11);
    pub const LEFT_ALT: Self = Self(0x12);
    pub const PAUSE_BREAK: Self = Self(0x13);
    pub const CAPS_LOCK: Self = Self(0x14);
    pub const ESCAPE: Self = Self(0x1b);
    pub const SPACE: Self = Self(0x20);
    pub const PAGE_UP: Self = Self(0x21);
    pub const PAGE_DOWN: Self = Self(0x22);
    pub const END: Self = Self(0x23);
    pub const HOME: Self = Self(0x24);
    pub const LEFT: Self = Self(0x25);
    pub const UP: Self = Self(0x26);
    pub const RIGHT: Self = Self(0x27);
    pub const DOWN: Self = Self(0x28);
    pub const PRINT_SCREEN: Self = Self(0x2a);
    pub const DELETE: Self = Self(0x2e);
    /// The keys of the characters in `FROM_RIGHT_PARENTHESIS` start here.
    pub const RIGHT_PARENTHESIS: Self = Self(0x60);
    pub const F1: Self = Self(0x70);
    pub const F3: Self = Self(0x72);
    /// The key of an apostrophe is the next one.
    pub const DOUBLE_QUOTE: Self = Self(0x7c);
    pub const INSERT: Self = Self(0x7e);
    /// The keys of the characters in `FROM_SEMICOLON` start here.
    pub const SEMICOLON: Self = Self(0x7f);
    pub const NUM_LOCK: Self = Self(0x90);
    pub const SCROLL_LOCK: Self = Self(0x91);
    pub const LEFT_SUPER: Self = Self(0x92);
    pub const MENU: Self = Self(0xab);
    pub const RIGHT_SUPER: Self = Self(0xac);
    pub const RIGHT_SHIFT: Self = Self(0xb0);
    pub const RIGHT_CONTROL: Self = Self(0xb1);
    pub const RIGHT_ALT: Self = Self(0xb2);

    /// The key from F1 to F12.
    pub const fn function(number: u8) -> Self {
        Self(Self::F1.0 + number - 1)
    }

    /// The key that types the character, if a keyboard has one.
    pub fn of_character(code_point: u32) -> Option<Self> {
        // The keys of these characters follow each other.
        const FROM_RIGHT_PARENTHESIS: &str = ")!@#$%^&*(+-/,.:";
        const FROM_DOUBLE_QUOTE: &str = "\"'";
        const FROM_SEMICOLON: &str = ";<=>?[]\\_{}|~`";

        let character = char::from_u32(code_point)?;
        let offset_in = |characters: &str| Some(characters.find(character)? as u8);
        Some(match character {
            '\u{8}' => Self::BACKSPACE,
            '\t' => Self::TAB,
            '\n' => Self::RETURN,
            ' ' => Self::SPACE,
            'a'..='z' | 'A'..='Z' | '0'..='9' => Self(character.to_ascii_uppercase() as u8),
            _ => Self(
                offset_in(FROM_RIGHT_PARENTHESIS)
                    .map(|offset| Self::RIGHT_PARENTHESIS.0 + offset)
                    .or_else(|| Some(Self::DOUBLE_QUOTE.0 + offset_in(FROM_DOUBLE_QUOTE)?))
                    .or_else(|| Some(Self::SEMICOLON.0 + offset_in(FROM_SEMICOLON)?))?,
            ),
        })
    }

    /// The key of `CSI 1;<modifiers> <letter>` and `SS3 <letter>`.
    pub fn of_letter(letter: u8) -> Option<Self> {
        Some(match letter {
            b'A' => Self::UP,
            b'B' => Self::DOWN,
            b'C' => Self::RIGHT,
            b'D' => Self::LEFT,
            b'H' => Self::HOME,
            b'F' => Self::END,
            b'P' => Self::function(1),
            b'Q' => Self::function(2),
            b'S' => Self::function(4),
            _ => return None,
        })
    }

    /// The key of `CSI <number>;<modifiers> ~`.
    pub fn of_tilde_number(number: u32) -> Option<Self> {
        Some(match number {
            1 | 7 => Self::HOME,
            2 => Self::INSERT,
            3 => Self::DELETE,
            4 | 8 => Self::END,
            5 => Self::PAGE_UP,
            6 => Self::PAGE_DOWN,
            11..=15 => Self::function(number as u8 - 10),
            17..=21 => Self::function(number as u8 - 11),
            23 | 24 => Self::function(number as u8 - 12),
            _ => return None,
        })
    }

    /// The key that the keyboard protocol reports by the number, and the character that a key event carries for it, or
    /// zero for a key without one. The number is a code point, or a private-use one for a key that types nothing.
    pub fn of_number(number: u32) -> Option<(Self, u32)> {
        let key_without_character = match number {
            0x1b => return Some((Self::ESCAPE, 0x1b)),
            0x0d => return Some((Self::RETURN, 0x0a)),
            0x7f => return Some((Self::BACKSPACE, 0x08)),
            57358 => Self::CAPS_LOCK,
            57359 => Self::SCROLL_LOCK,
            57360 => Self::NUM_LOCK,
            57361 => Self::PRINT_SCREEN,
            57362 => Self::PAUSE_BREAK,
            57363 => Self::MENU,
            57441 => Self::LEFT_SHIFT,
            57442 => Self::LEFT_CONTROL,
            57443 => Self::LEFT_ALT,
            57444 => Self::LEFT_SUPER,
            57447 => Self::RIGHT_SHIFT,
            57448 => Self::RIGHT_CONTROL,
            57449 => Self::RIGHT_ALT,
            57450 => Self::RIGHT_SUPER,
            _ => return Some((Self::of_character(number)?, number)),
        };
        Some((key_without_character, 0))
    }
}

/// The modifiers that were held, with the bits of Web::UIEvents::KeyModifier. TerminalWebView.cpp asserts that the two
/// agree.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Modifiers(pub u8);

impl Modifiers {
    pub const NONE: Self = Self(0);
    pub const ALT: Self = Self(1);
    pub const CONTROL: Self = Self(2);
    pub const SHIFT: Self = Self(4);
    pub const SUPER: Self = Self(8);

    /// From the bits of the keyboard protocol, which mouse reports carry two bits higher and without Super.
    pub fn from_terminal_bits(bits: u32) -> Self {
        [(1, Self::SHIFT), (2, Self::ALT), (4, Self::CONTROL), (8, Self::SUPER)]
            .into_iter()
            .filter(|(bit, _)| bits & bit != 0)
            .fold(Self::NONE, |modifiers, (_, modifier)| modifiers.with(modifier))
    }

    pub fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn has_any(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}
