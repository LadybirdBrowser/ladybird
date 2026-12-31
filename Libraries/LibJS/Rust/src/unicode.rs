/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The text transformations of LibUnicode, through its C exports, so the runtime maps case and normalizes text with
//! the same ICU data as the rest of Ladybird.

use core::ffi::c_void;

use ak::Utf16String;

use crate::utf16::{MAX_STRING_LENGTH, Utf16View};

pub mod calendar;
pub mod date_time_format;
pub mod display_names;
pub mod intl;
pub mod number_format;
pub mod relative_time_format;
pub mod time_zone;

#[repr(C)]
pub(crate) struct UnicodeTextMappingOutput {
    context: *mut c_void,
    allocate_text: unsafe extern "C" fn(context: *mut c_void, length: usize) -> *mut u16,
    append_edit: unsafe extern "C" fn(
        context: *mut c_void,
        source_start: usize,
        source_length: usize,
        destination_start: usize,
        destination_length: usize,
    ),
}

unsafe extern "C" {
    fn unicode_try_apply_case_mapping(
        text: *const u16,
        length: usize,
        mapping: u8,
        locale: *const u16,
        locale_length: usize,
        preserve_existing: bool,
        max_length: usize,
        output: UnicodeTextMappingOutput,
    ) -> bool;
    fn unicode_normalize(
        text: *const u16,
        length: usize,
        form: u8,
        starter_prefix: usize,
        max_length: usize,
        context: *mut c_void,
        set_result: unsafe extern "C" fn(*mut c_void, *const u16, usize),
    ) -> bool;
}

/// Unicode::CaseMapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CaseMapping {
    Lowercase,
    Uppercase,
    Titlecase,
}

/// Unicode::NormalizationForm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NormalizationForm {
    NFD,
    NFC,
    NFKD,
    NFKC,
}

impl NormalizationForm {
    /// The start of the first block that needs ICU, or None if the entire
    /// input is normalized. Every accepted unit has combining class zero
    /// and Quick_Check=Yes in this form. These ranges exclude surrogates,
    /// Hangul jamo and the combining marks in the kana block.
    #[inline]
    pub(crate) fn first_unchecked_block(self, text: Utf16View<'_>) -> Option<usize> {
        if text.has_ascii_storage() {
            return None;
        }
        let view = text.as_ak_view();
        match self {
            Self::NFC if matches!(text, Utf16View::Latin1(_)) => None,
            Self::NFC => view.first_matching_code_unit_block(|unit| {
                // NB: Include Latin, Greek and Cyrillic letters, general punctuation,
                //     Japanese and Chinese text and precomposed Hangul syllables.
                !((unit < 0x0300)
                    | (0x0388..=0x0482).contains(&unit)
                    | (0x2002..=0x206f).contains(&unit)
                    | (0x3000..=0x3029).contains(&unit)
                    | (0x3030..=0x3098).contains(&unit)
                    | (0x309b..=0x9fff).contains(&unit)
                    | (0xac00..=0xd7a3).contains(&unit))
            }),
            Self::NFKC => view.first_matching_code_unit_block(|unit| {
                !((unit < 0x00a0)
                    | (0x00bf..=0x0131).contains(&unit)
                    | (0x3400..=0x9fff).contains(&unit)
                    | (0xac00..=0xd7a3).contains(&unit))
            }),
            Self::NFD | Self::NFKD => {
                view.first_matching_code_unit_block(|unit| !((unit < 0x00a0) | (0x3400..=0x9fff).contains(&unit)))
            }
        }
    }
}

unsafe extern "C" fn allocate_text(context: *mut c_void, length: usize) -> *mut u16 {
    // SAFETY: The context is the output buffer the caller passed, which outlives the call.
    let output = unsafe { &mut *context.cast::<Vec<u16>>() };
    output.resize(length, 0);
    output.as_mut_ptr()
}

unsafe extern "C" fn ignore_edit(_: *mut c_void, _: usize, _: usize, _: usize, _: usize) {}

/// Calls a LibUnicode export that writes text through a UnicodeTextMappingOutput, and collects the text it writes,
/// along with what the export returns.
pub(crate) fn collect_text<R>(write: impl FnOnce(UnicodeTextMappingOutput) -> R) -> (R, Vec<u16>) {
    let mut output: Vec<u16> = Vec::new();
    let result = write(UnicodeTextMappingOutput {
        context: (&raw mut output).cast(),
        allocate_text,
        append_edit: ignore_edit,
    });
    (result, output)
}

/// Calls a LibUnicode text mapping with `text` and collects the text it writes.
fn map_text(text: Utf16View<'_>, map: impl FnOnce(&[u16], UnicodeTextMappingOutput) -> bool) -> Option<Utf16String> {
    text.with_utf16_code_units(|units| {
        let (fits, output) = collect_text(|output| map(units, output));
        fits.then(|| Utf16String::from_utf16(&output))
    })
}

/// Unicode::apply_case_mapping: the full case mapping of `text`, in `locale` or else the root locale.
pub fn apply_case_mapping(
    text: Utf16View<'_>,
    mapping: CaseMapping,
    locale: Option<Utf16View<'_>>,
    preserve_existing: bool,
) -> Option<Utf16String> {
    let locale_code_units: Option<Vec<u16>> = locale.map(|locale| locale.code_units().collect());
    map_text(text, |code_units, output| {
        let (locale_pointer, locale_length) = locale_code_units
            .as_ref()
            .map_or((core::ptr::null(), 0), |locale| (locale.as_ptr(), locale.len()));
        // SAFETY: The text and locale buffers are valid for their lengths, and the output writes into a Vec.
        unsafe {
            unicode_try_apply_case_mapping(
                code_units.as_ptr(),
                code_units.len(),
                mapping as u8,
                locale_pointer,
                locale_length,
                preserve_existing,
                MAX_STRING_LENGTH,
                output,
            )
        }
    })
}

/// Unicode::normalize: `text` in the normalization form `form`.
pub(crate) fn normalize(text: &Utf16String, form: NormalizationForm, starter_prefix: usize) -> Option<Utf16String> {
    unsafe extern "C" fn set_result(context: *mut c_void, units: *const u16, length: usize) {
        // SAFETY: The caller lends us the ICU buffer for this call and passes a unique pointer to the result.
        unsafe {
            *context.cast::<Option<Utf16String>>() =
                Some(Utf16String::from_utf16(ak::slice_from_raw_parts(units, length)));
        }
    }

    let mut result: Option<Utf16String> = None;
    let fits = Utf16View::of_string(text).with_utf16_code_units(|units| {
        // SAFETY: The input and result live through the call. LibUnicode calls set_result synchronously
        //         and only if the input did not pass the quick check.
        unsafe {
            unicode_normalize(
                units.as_ptr(),
                units.len(),
                form as u8,
                starter_prefix,
                MAX_STRING_LENGTH,
                (&raw mut result).cast(),
                set_result,
            )
        }
    });
    fits.then(|| result.unwrap_or_else(|| text.clone()))
}
