/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use smallvec::SmallVec;

#[derive(Clone, Copy)]
pub enum Input<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

impl Input<'_> {
    fn len(self) -> usize {
        match self {
            Self::Latin1(input) => input.len(),
            Self::Utf16(input) => input.len(),
        }
    }

    fn code_unit_at(self, index: usize) -> u16 {
        match self {
            Self::Latin1(input) => u16::from(input[index]),
            Self::Utf16(input) => input[index],
        }
    }
}

pub struct Parser<'a> {
    input: Input<'a>,
    position: usize,
}

#[expect(
    clippy::result_unit_err,
    reason = "these productions distinguish only success and failure"
)]
impl<'a> Parser<'a> {
    pub fn new(input: Input<'a>) -> Self {
        Self { input, position: 0 }
    }

    pub fn done(&self) -> bool {
        self.position >= self.input.len()
    }

    pub fn current_ascii(&self) -> Option<u8> {
        if self.done() { None } else { self.ascii_at(0) }
    }

    pub fn current(&self) -> Option<u16> {
        (!self.done()).then(|| self.input.code_unit_at(self.position))
    }

    pub(crate) fn ascii_at(&self, offset: usize) -> Option<u8> {
        let index = self.position.checked_add(offset)?;
        if index >= self.input.len() {
            return None;
        }
        u8::try_from(self.input.code_unit_at(index)).ok()
    }

    pub fn consume(&mut self) -> u16 {
        let unit = self.input.code_unit_at(self.position);
        self.position += 1;
        unit
    }

    pub fn consume_specific(&mut self, expected: &[u8]) -> bool {
        if expected
            .iter()
            .enumerate()
            .all(|(offset, expected)| self.ascii_at(offset) == Some(*expected))
        {
            self.position += expected.len();
            true
        } else {
            false
        }
    }

    pub fn parse_whitespace(&mut self) {
        while self.current_ascii().is_some_and(is_whitespace) {
            self.consume();
        }
    }

    /// Consumes optional comma-wsp and returns whether it included a comma.
    pub fn parse_optional_comma_whitespace(&mut self) -> bool {
        self.parse_whitespace();
        if self.current_ascii() != Some(b',') {
            return false;
        }
        self.consume();
        self.parse_whitespace();
        true
    }

    pub fn parse_number(&mut self) -> Result<f32, ()> {
        let number = self.parse_number_as::<f32>()?;
        number.is_finite().then_some(number).ok_or(())
    }

    pub fn parse_number_as_f64(&mut self) -> Result<f64, ()> {
        let number = self.parse_number_as::<f64>()?;
        number.is_finite().then_some(number).ok_or(())
    }

    // https://svgwg.org/svg2-draft/types.html#syntax
    fn parse_number_as<T: std::str::FromStr>(&mut self) -> Result<T, ()> {
        let start = self.position;
        if matches!(self.current_ascii(), Some(b'+' | b'-')) {
            self.consume();
        }

        let digits_start = self.position;
        while self.current_ascii().is_some_and(|unit| unit.is_ascii_digit()) {
            self.consume();
        }
        if self.current_ascii() == Some(b'.') {
            self.consume();
            let fraction_start = self.position;
            while self.current_ascii().is_some_and(|unit| unit.is_ascii_digit()) {
                self.consume();
            }
            if self.position == fraction_start {
                return Err(());
            }
        } else if self.position == digits_start {
            return Err(());
        }

        if matches!(self.current_ascii(), Some(b'e' | b'E')) {
            let exponent_start = self.position;
            self.consume();
            if matches!(self.current_ascii(), Some(b'+' | b'-')) {
                self.consume();
            }
            let digits_start = self.position;
            while self.current_ascii().is_some_and(|unit| unit.is_ascii_digit()) {
                self.consume();
            }
            if self.position == digits_start {
                self.position = exponent_start;
            }
        }

        let number = self.ascii_range(start, self.position)?;
        std::str::from_utf8(&number).map_err(|_| ())?.parse().map_err(|_| ())
    }

    pub fn parse_integer(&mut self) -> Result<i32, ()> {
        let start = self.position;
        if matches!(self.current_ascii(), Some(b'+' | b'-')) {
            self.consume();
        }
        let digits_start = self.position;
        while self.current_ascii().is_some_and(|unit| unit.is_ascii_digit()) {
            self.consume();
        }
        if self.position == digits_start {
            return Err(());
        }
        let integer = self.ascii_range(start, self.position)?;
        std::str::from_utf8(&integer)
            .map_err(|_| ())?
            .parse::<i32>()
            .map_err(|_| ())
    }

    pub fn parse_number_as_integer(&mut self) -> Result<i32, ()> {
        // NB: Going through f32 would round some integers that fit in i32.
        let start = self.position;
        if let Ok(integer) = self.parse_integer()
            && !matches!(self.current_ascii(), Some(b'.' | b'e' | b'E'))
        {
            return Ok(integer);
        }

        self.position = start;
        // INTEROP: Chromium, Firefox and WebKit clamp order="2147483648" to i32::MAX.
        //          Use a saturating cast after parse_number() has rejected non-finite values.
        self.parse_number().map(|number| number as i32)
    }

    pub fn matches_comma_whitespace(&self) -> bool {
        self.current_ascii()
            .is_some_and(|unit| unit == b',' || is_whitespace(unit))
    }

    fn ascii_range(&self, start: usize, end: usize) -> Result<SmallVec<[u8; 32]>, ()> {
        let mut bytes = SmallVec::with_capacity(end - start);
        for index in start..end {
            bytes.push(u8::try_from(self.input.code_unit_at(index)).map_err(|_| ())?);
        }
        Ok(bytes)
    }
}

fn is_whitespace(unit: u8) -> bool {
    matches!(unit, b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}
