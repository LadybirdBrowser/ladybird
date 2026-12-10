/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The constructor of DOMParser, https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparser

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::ConstructedCppCell;
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_html_dom_parser_create_for_constructor() -> *mut c_void;
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-domparser-constructor
pub(crate) fn construct(_: &BrandedCallContext<'_>) -> WebIdlResult<ConstructedCppCell> {
    // The new DOMParser() constructor steps are to do nothing.
    // SAFETY: LibWeb creates a new DOMParser.
    let parser = unsafe { web_html_dom_parser_create_for_constructor() };
    Ok(ConstructedCppCell(
        NonNull::new(parser).expect("LibWeb creates the parser"),
    ))
}
