/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::error::{Error, ErrorOr};
use ak::{GenericLexer, UnsignedInteger, parse_ascii_digits};

pub(crate) fn consume<'a>(lexer: &mut GenericLexer<'a, u8>, count: usize) -> &'a [u8] {
    let mut remaining = count;
    lexer.consume_while(|_| {
        let Some(next_remaining) = remaining.checked_sub(1) else {
            return false;
        };
        remaining = next_remaining;
        true
    })
}

pub(crate) fn next_is(lexer: &GenericLexer<'_, u8>, predicate: impl FnOnce(u8) -> bool) -> bool {
    lexer.peek().is_some_and(predicate)
}

pub(crate) fn next_is_any_of(lexer: &GenericLexer<'_, u8>, characters: &[u8]) -> bool {
    next_is(lexer, |character| characters.contains(&character))
}

pub(crate) fn consume_decimal_integer<T: UnsignedInteger + PartialEq>(lexer: &mut GenericLexer<'_, u8>) -> ErrorOr<T> {
    let rollback_position = lexer.tell();
    let result = (|| {
        let mut has_minus_sign = false;

        if next_is_any_of(lexer, b"+-") && lexer.consume() == Some(b'-') {
            has_minus_sign = true;
        }

        let number_view = lexer.consume_while(|character| character.is_ascii_digit());
        if number_view.is_empty() {
            return Err(Error::from_errno(libc::EINVAL));
        }

        let Some(number) = parse_ascii_digits::<T>(number_view, 10) else {
            return Err(Error::from_errno(libc::ERANGE));
        };

        if !has_minus_sign {
            return Ok(number);
        }

        if number != T::ZERO {
            return Err(Error::from_errno(libc::ERANGE));
        }
        Ok(T::ZERO)
    })();
    if result.is_err() {
        lexer.retreat(lexer.tell().wrapping_sub(rollback_position));
    }
    result
}

pub fn consume_one_digit_decimal(lexer: &mut GenericLexer<'_, u8>) -> Option<u8> {
    let digits = consume(lexer, 1);
    if digits.len() != 1 {
        return None;
    }
    parse_ascii_digits::<u8>(digits, 10)
}

pub fn consume_two_digit_decimal(lexer: &mut GenericLexer<'_, u8>) -> Option<u8> {
    let digits = consume(lexer, 2);
    if digits.len() != 2 {
        return None;
    }
    parse_ascii_digits::<u8>(digits, 10)
}

pub fn consume_two_digit_hexadecimal(lexer: &mut GenericLexer<'_, u8>) -> Option<u8> {
    let digits = consume(lexer, 2);
    if digits.len() != 2 {
        return None;
    }
    parse_ascii_digits::<u8>(digits, 16)
}
