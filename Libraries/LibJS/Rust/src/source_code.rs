/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The code a script, module or function was compiled from, which functions keep to compile themselves lazily and to
//! recover their [[SourceText]].

use std::rc::Rc;
use std::sync::Arc;

use ak::Utf16String;

use crate::source_text::SourceText;
use crate::utf16::Utf16View;

pub struct SourceCode {
    filename: Utf16String,
    /// Whether the code chose its filename itself.
    is_named_by_its_code: bool,
    code: Arc<SourceText>,
}

impl SourceCode {
    pub fn create(filename: Utf16String, code: Utf16String) -> Rc<SourceCode> {
        Rc::new(Self {
            filename,
            is_named_by_its_code: false,
            code: SourceText::of(&code),
        })
    }

    /// The source code of an eval or a dynamic function, which has no filename but the one in its sourceURL comment.
    pub fn create_for_dynamic_code(source_url: Option<Utf16String>, code: &Utf16String) -> Rc<SourceCode> {
        Rc::new(Self {
            is_named_by_its_code: source_url.is_some(),
            filename: source_url.unwrap_or_default(),
            code: SourceText::of(code),
        })
    }

    /// Source code under `filename` that shares the code of `other`, parked or not.
    pub fn create_sharing_code(filename: Utf16String, other: &SourceCode) -> Rc<SourceCode> {
        Rc::new(Self {
            filename,
            is_named_by_its_code: false,
            code: Arc::clone(&other.code),
        })
    }

    pub fn filename(&self) -> &Utf16String {
        &self.filename
    }

    /// Whether the code chose its filename itself, so that the filename does not tell where the code is from.
    pub fn is_named_by_its_code(&self) -> bool {
        self.is_named_by_its_code
    }

    /// The code, which is decompressed first if nothing asked for it in a while (see [`SourceText`]).
    pub fn code(&self) -> Utf16String {
        self.code.get()
    }

    pub fn length_in_code_units(&self) -> usize {
        self.code.length_in_code_units()
    }

    pub fn source_text_from_offsets(&self, start_offset: usize, length: usize) -> Utf16String {
        if length == 0 {
            return Utf16String::default();
        }

        assert!(start_offset <= usize::MAX - length);

        Utf16View::of_string(&self.code.get())
            .substring_view(start_offset, length)
            .to_utf16_string()
    }
}
