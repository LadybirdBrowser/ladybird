/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DOMParser, https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparser

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrap_node;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::interface::ConstructedCppCell;
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};

unsafe extern "C" {
    fn web_html_dom_parser_create_for_constructor() -> *mut c_void;
    fn web_html_dom_parser_parse_from_string(
        relevant_settings_object: *mut c_void,
        compliant_string: usize,
        r#type: DOMParserSupportedType,
    ) -> NonNull<NodeCell>;
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparsersupportedtype
// NB: Bindings::DOMParserSupportedType in C++ has the values of this.
#[allow(
    non_camel_case_types,
    reason = "The bindings name the values like the C++ bindings do"
)]
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum DOMParserSupportedType {
    Text_Html,
    Text_Xml,
    Application_Xml,
    Application_XhtmlXml,
    Image_SvgXml,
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

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-domparser-parsefromstring
pub(crate) fn parse_from_string(
    _: &CppInterface,
    cx: &BrandedCallContext<'_>,
    string: TrustedHTMLOrDOMString,
    r#type: DOMParserSupportedType,
) -> WebIdlResult<CppInterface> {
    // NB: This uses the settings object of the realm of the call as this's relevant settings object, and its global
    //     object, in the principal realm, as this's relevant global object, as LibWeb always has.
    let settings_object = relevant_settings_object(cx.realm().global_object());
    let global = settings_object.global_object();

    // 1. Let compliantString to the result of invoking the Get Trusted Type compliant string algorithm with
    //    TrustedHTML, this's relevant global object, string, "DOMParser parseFromString", and "script".
    let compliant_string = get_trusted_type_compliant_string(
        cx.vm(),
        TrustedTypeName::TrustedHTML,
        global,
        &TrustedTypeOrString::from(string),
        &Utf16String::from_utf8("DOMParser parseFromString"),
        &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
    )?;

    // NB: C++ runs the remaining steps, see DOMParser.cpp.
    // SAFETY: The settings object is live, and the bindings run on the main thread.
    let document = unsafe {
        web_html_dom_parser_parse_from_string(settings_object.as_ptr(), compliant_string.raw_identity(), r#type)
    };
    // SAFETY: LibWeb returns a new live Document, and the wrapper is one of a Document.
    Ok(unsafe { CppInterface::from_wrapper(wrap_node(cx, node_of(document.as_ref()))) })
}
