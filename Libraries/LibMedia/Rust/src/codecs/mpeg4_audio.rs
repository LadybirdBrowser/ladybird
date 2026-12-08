/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::aac;
use crate::codecs::codec_string::{consume_decimal_integer, consume_two_digit_hexadecimal, next_is};
use ak::GenericLexer;

// https://mp4ra.org/registered-types/object-types
pub const MPEG2_BACKWARDS_COMPATIBLE_AUDIO_OBJECT_TYPE_INDICATION: u8 = 0x69;
pub const MPEG1_AUDIO_OBJECT_TYPE_INDICATION: u8 = 0x6B;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MP3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    AAC(aac::Parameters),
    MP3(MP3),
}

pub fn parse_codec_parameters(lexer: &mut GenericLexer<'_, u8>) -> Option<Codec> {
    if !lexer.consume_specific(b'.') {
        return None;
    }

    let object_type_indication = consume_two_digit_hexadecimal(lexer)?;

    if object_type_indication == aac::MPEG4_AUDIO_OBJECT_TYPE_INDICATION {
        let mut audio_object_type: Option<u32> = None;
        if !lexer.is_eof() {
            if !lexer.consume_specific(b'.') || !next_is(lexer, |character| character.is_ascii_digit()) {
                return None;
            }
            let Ok(result) = consume_decimal_integer::<u32>(lexer) else {
                return None;
            };
            audio_object_type = Some(result);
        }
        if !lexer.is_eof() {
            return None;
        }
        return Some(Codec::AAC(aac::Parameters {
            object_type_indication,
            audio_object_type,
        }));
    }

    if [
        aac::MPEG2_MAIN_OBJECT_TYPE_INDICATION,
        aac::MPEG2_LOW_COMPLEXITY_OBJECT_TYPE_INDICATION,
        aac::MPEG2_SCALEABLE_SAMPLING_RATE_OBJECT_TYPE_INDICATION,
    ]
    .contains(&object_type_indication)
    {
        if !lexer.is_eof() {
            return None;
        }
        return Some(Codec::AAC(aac::Parameters {
            object_type_indication,
            audio_object_type: None,
        }));
    }

    if [
        MPEG2_BACKWARDS_COMPATIBLE_AUDIO_OBJECT_TYPE_INDICATION,
        MPEG1_AUDIO_OBJECT_TYPE_INDICATION,
    ]
    .contains(&object_type_indication)
    {
        if !lexer.is_eof() {
            return None;
        }
        return Some(Codec::MP3(MP3));
    }

    None
}
