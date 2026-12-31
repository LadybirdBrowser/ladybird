/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The parts of LibUnicode that Rust reaches through LibUnicode/IntlExports.h.

use core::ffi::c_void;

use ak::Utf16StringUnits;

/// A borrowed UTF-16 string, as LibUnicode's IntlExports.h declares UnicodeIntlText.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct UnicodeIntlText {
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    is_ascii: bool,
}

impl UnicodeIntlText {
    pub(crate) fn of(text: &[u16]) -> Self {
        Self {
            latin1: core::ptr::null(),
            utf16: text.as_ptr(),
            length: text.len(),
            is_ascii: false,
        }
    }

    pub(crate) fn of_units(text: &Utf16StringUnits<'_>) -> Self {
        let (latin1, is_ascii) = match text {
            Utf16StringUnits::Ascii(units) => (*units, true),
            Utf16StringUnits::Latin1(units) => (*units, false),
            Utf16StringUnits::Utf16(units) => return Self::of(units),
        };
        Self {
            latin1: latin1.as_ptr(),
            utf16: core::ptr::null(),
            length: latin1.len(),
            is_ascii,
        }
    }
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Whether the bidirectional character type of the code point is L.
    pub(crate) safe fn unicode_code_point_is_strongly_left_to_right(code_point: u32) -> bool;
    /// Whether the bidirectional character type of the code point is AL or R.
    pub(crate) safe fn unicode_code_point_is_strongly_right_to_left(code_point: u32) -> bool;
    #[allow(
        clippy::too_many_arguments,
        reason = "the export takes the arguments of Unicode::Collator::create"
    )]
    fn unicode_collator_create(
        locale: UnicodeIntlText,
        usage: u8,
        collation: UnicodeIntlText,
        has_sensitivity: bool,
        sensitivity: u8,
        case_first: u8,
        numeric: bool,
        has_ignore_punctuation: bool,
        ignore_punctuation: bool,
    ) -> *mut c_void;
    fn unicode_collator_destroy(collator: *mut c_void);
    fn unicode_collator_create_substring_searcher(
        collator: *const c_void,
        haystack: UnicodeIntlText,
        needle: UnicodeIntlText,
    ) -> *mut c_void;
    fn unicode_substring_searcher_find_from(
        searcher: *mut c_void,
        offset: usize,
        start: *mut usize,
        end: *mut usize,
    ) -> bool;
    fn unicode_substring_searcher_destroy(searcher: *mut c_void);
    fn unicode_segmenter_create(locale: UnicodeIntlText, granularity: u8) -> *mut c_void;
    fn unicode_segmenter_clone(segmenter: *const c_void) -> *mut c_void;
    fn unicode_segmenter_set_segmented_text(segmenter: *mut c_void, text: UnicodeIntlText);
    fn unicode_segmenter_previous_boundary(
        segmenter: *mut c_void,
        index: usize,
        inclusive: bool,
        boundary: *mut usize,
    ) -> bool;
    fn unicode_segmenter_next_boundary(
        segmenter: *mut c_void,
        index: usize,
        inclusive: bool,
        boundary: *mut usize,
    ) -> bool;
    fn unicode_segmenter_is_current_boundary_word_like(segmenter: *const c_void) -> bool;
    fn unicode_segmenter_destroy(segmenter: *mut c_void);
}

#[cfg(test)]
mod test_stubs {
    use super::UnicodeIntlText;
    use core::ffi::c_void;

    #[unsafe(no_mangle)]
    #[allow(clippy::too_many_arguments, reason = "the stub stands in for the export")]
    extern "C" fn unicode_collator_create(
        _: UnicodeIntlText,
        _: u8,
        _: UnicodeIntlText,
        _: bool,
        _: u8,
        _: u8,
        _: bool,
        _: bool,
        _: bool,
    ) -> *mut c_void {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_collator_destroy(_: *mut c_void) {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_collator_create_substring_searcher(
        _: *const c_void,
        _: UnicodeIntlText,
        _: UnicodeIntlText,
    ) -> *mut c_void {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_substring_searcher_find_from(_: *mut c_void, _: usize, _: *mut usize, _: *mut usize) -> bool {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_substring_searcher_destroy(_: *mut c_void) {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_create(_: UnicodeIntlText, _: u8) -> *mut c_void {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_clone(_: *const c_void) -> *mut c_void {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_set_segmented_text(_: *mut c_void, _: UnicodeIntlText) {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_previous_boundary(_: *mut c_void, _: usize, _: bool, _: *mut usize) -> bool {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_next_boundary(_: *mut c_void, _: usize, _: bool, _: *mut usize) -> bool {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_is_current_boundary_word_like(_: *const c_void) -> bool {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_destroy(_: *mut c_void) {
        unreachable!("no unit test segments a document");
    }
}

/// A Unicode::Collator for searching at the primary level of strength, which this owns.
pub(crate) struct Collator(*mut c_void);

impl Collator {
    /// A collator that compares base characters, as a search "using a base character comparison, or the primary
    /// level, as defined in UTS10" does.
    pub(crate) fn for_base_character_search() -> Self {
        const USAGE_SEARCH: u8 = 1;
        const SENSITIVITY_BASE: u8 = 0;
        const CASE_FIRST_FALSE: u8 = 2;
        // SAFETY: The locale and collation are the empty string.
        let collator = unsafe {
            unicode_collator_create(
                UnicodeIntlText::of(&[]),
                USAGE_SEARCH,
                UnicodeIntlText::of(&[]),
                true,
                SENSITIVITY_BASE,
                CASE_FIRST_FALSE,
                false,
                true,
                false,
            )
        };
        assert!(!collator.is_null());
        Self(collator)
    }

    /// A search for `needle` in `haystack`, of which the searcher keeps its own copies.
    pub(crate) fn substring_searcher(&self, haystack: &[u16], needle: &[u16]) -> SubstringSearcher {
        // SAFETY: The collator is live, and the library copies both strings during the call.
        let searcher = unsafe {
            unicode_collator_create_substring_searcher(
                self.0,
                UnicodeIntlText::of(haystack),
                UnicodeIntlText::of(needle),
            )
        };
        assert!(!searcher.is_null());
        SubstringSearcher(searcher)
    }
}

impl Drop for Collator {
    fn drop(&mut self) {
        // SAFETY: This owns the collator, which nothing uses after it is dropped.
        unsafe { unicode_collator_destroy(self.0) };
    }
}

/// A Unicode::Collator::SubstringSearcher, which this owns.
pub(crate) struct SubstringSearcher(*mut c_void);

impl SubstringSearcher {
    /// The first match at or after `offset`, as the offsets of its first code unit and of the code unit after it.
    pub(crate) fn find_from(&mut self, offset: usize) -> Option<(usize, usize)> {
        let (mut start, mut end) = (0, 0);
        // SAFETY: The searcher is live.
        let found = unsafe { unicode_substring_searcher_find_from(self.0, offset, &raw mut start, &raw mut end) };
        found.then_some((start, end))
    }
}

impl Drop for SubstringSearcher {
    fn drop(&mut self) {
        // SAFETY: This owns the searcher, which nothing uses after it is dropped.
        unsafe { unicode_substring_searcher_destroy(self.0) };
    }
}

/// The units into which a segmenter splits text, numbered as Unicode::SegmenterGranularity.
#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum SegmenterGranularity {
    Grapheme = 0,
    Word = 3,
}

/// A Unicode::Segmenter, which this owns, with its own copy of the text it segments.
pub(crate) struct Segmenter(*mut c_void);

impl Segmenter {
    /// A segmenter of `text` into words, as `locale` has them, or as the default locale has them for an empty `locale`.
    pub(crate) fn words(locale: &[u16], text: &[u16]) -> Self {
        let segmenter = Self::new(locale, SegmenterGranularity::Word);
        segmenter.set_text(&Utf16StringUnits::Utf16(text));
        segmenter
    }

    /// A segmenter into the units that `locale` has, or the default locale for an empty `locale`, without a text.
    pub(crate) fn new(locale: &[u16], granularity: SegmenterGranularity) -> Self {
        // SAFETY: The library copies the locale during the call.
        let segmenter = unsafe { unicode_segmenter_create(UnicodeIntlText::of(locale), granularity as u8) };
        assert!(!segmenter.is_null());
        Self(segmenter)
    }

    pub(crate) fn set_text(&self, text: &Utf16StringUnits<'_>) {
        // SAFETY: The segmenter is live, and the library copies the text during the call.
        unsafe { unicode_segmenter_set_segmented_text(self.0, UnicodeIntlText::of_units(text)) };
    }

    pub(crate) fn previous_boundary(&self, index: usize, inclusive: bool) -> Option<usize> {
        let mut boundary = 0;
        // SAFETY: The segmenter is live.
        let found = unsafe { unicode_segmenter_previous_boundary(self.0, index, inclusive, &raw mut boundary) };
        found.then_some(boundary)
    }

    pub(crate) fn next_boundary(&self, index: usize, inclusive: bool) -> Option<usize> {
        let mut boundary = 0;
        // SAFETY: The segmenter is live.
        let found = unsafe { unicode_segmenter_next_boundary(self.0, index, inclusive, &raw mut boundary) };
        found.then_some(boundary)
    }

    /// https://wicg.github.io/scroll-to-text-fragment/#word-boundaries
    /// A word boundary is defined in UAX29 in UAX29#Word_Boundaries.
    pub(crate) fn is_boundary(&self, index: usize) -> bool {
        self.next_boundary(index, true) == Some(index)
    }

    /// Whether the segment that ends at the boundary the segmenter found last is word-like.
    pub(crate) fn is_current_boundary_word_like(&self) -> bool {
        // SAFETY: The segmenter is live.
        unsafe { unicode_segmenter_is_current_boundary_word_like(self.0) }
    }
}

impl Clone for Segmenter {
    fn clone(&self) -> Self {
        // SAFETY: The segmenter is live.
        let segmenter = unsafe { unicode_segmenter_clone(self.0) };
        assert!(!segmenter.is_null());
        Self(segmenter)
    }
}

impl Drop for Segmenter {
    fn drop(&mut self) {
        // SAFETY: This owns the segmenter, which nothing uses after it is dropped.
        unsafe { unicode_segmenter_destroy(self.0) };
    }
}
