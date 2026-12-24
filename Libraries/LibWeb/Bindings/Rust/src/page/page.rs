/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::Trace;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};

#[derive(Clone, Trace)]
pub(crate) struct CppPage(CppCell);

impl CppPage {
    pub(crate) fn from_lent(page: &LentCppCell<cpp_class::Page>) -> Self {
        Self(CppCell::from_lent(page))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }
}
