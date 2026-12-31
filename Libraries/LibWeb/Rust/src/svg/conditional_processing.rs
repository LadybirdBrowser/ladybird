/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The conditional processing attributes, which decide whether an SVG graphics element and its children are rendered.
//! https://svgwg.org/svg2-draft/struct.html#ConditionalProcessing

use crate::dom::layout_invalidation::{LayoutTreeUpdateReason, set_needs_layout_tree_update};
use core::ffi::c_void;

use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

use crate::css::style::element_facts::{ELEMENT_FACTS_BOX_KIND, record_element_facts};
use crate::dom::element::Element;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::stage::MainThread;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// The preferred languages of the user, each as the bytes that LibWeb lends for the call.
    fn web_html_preferred_languages(
        context: *mut c_void,
        on_language: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
}

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";
const MATHML_NAMESPACE: &str = "http://www.w3.org/1998/Math/MathML";

fn equals_ignoring_ascii_case(units: &[u16], bytes: &[u8]) -> bool {
    units.len() == bytes.len()
        && units
            .iter()
            .zip(bytes)
            .all(|(&unit, &byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
}

fn trim_ascii_whitespace(units: &[u16]) -> &[u16] {
    let start = units
        .iter()
        .position(|&unit| !is_ascii_whitespace(unit))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&unit| !is_ascii_whitespace(unit))
        .map_or(start, |end| end + 1);
    &units[start..end]
}

// https://svgwg.org/svg2-draft/struct.html#ConditionalProcessingRequiredExtensionsAttribute
fn required_extensions_evaluate_to_true(value: &[u16]) -> bool {
    // The value is a list of URL references which identify the required extensions, with the individual values
    // separated by white space. Determines whether all of the named extensions are supported by the user agent. If all
    // of the given extensions are supported, then the attribute evaluates to true; otherwise, the current element and
    // its children are skipped and thus will not be rendered.
    // If a null string or empty string value is given to attribute ‘requiredExtensions’, the attribute evaluates to
    // "false".
    let mut extensions = value
        .split(|&unit| is_ascii_whitespace(unit))
        .filter(|extension| !extension.is_empty())
        .peekable();
    if extensions.peek().is_none() {
        return false;
    }

    // INTEROP: Other browsers treat the HTML and MathML namespaces as supported extensions, since their content can be
    //          embedded with foreignObject.
    extensions.all(|extension| {
        [HTML_NAMESPACE, MATHML_NAMESPACE]
            .iter()
            .any(|namespace| extension.iter().copied().eq(namespace.encode_utf16()))
    })
}

// https://svgwg.org/svg2-draft/struct.html#ConditionalProcessingSystemLanguageAttribute
fn system_language_evaluates_to_true(value: &[u16]) -> bool {
    // If a null string or empty string value is given to attribute ‘systemLanguage’, the attribute evaluates to
    // "false".
    if value.is_empty() {
        return false;
    }

    // Evaluates to "true" if one of the language tags indicated by user preferences is a case-insensitive match of one
    // of the language tags given in the value of this parameter, or if one of the language tags indicated by user
    // preferences is a case-insensitive prefix of one of the language tags given in the value of this parameter such
    // that the first tag character following the prefix is "-".
    let mut preferred_languages: Vec<Vec<u8>> = Vec::new();
    unsafe extern "C" fn on_language(languages: *mut c_void, language: ak::Span<'_, u8>) {
        // SAFETY: The context is the vector below, and LibWeb lends the language for the call.
        unsafe { (*languages.cast::<Vec<Vec<u8>>>()).push(language.as_slice().to_vec()) };
    }
    // SAFETY: The vector outlives the call.
    unsafe { web_html_preferred_languages((&raw mut preferred_languages).cast(), on_language) };
    preferred_languages.iter().any(|preferred_tag| {
        value.split(|&unit| unit == u16::from(b',')).any(|language_tag| {
            let language_tag = trim_ascii_whitespace(language_tag);
            equals_ignoring_ascii_case(language_tag, preferred_tag)
                || (language_tag.len() > preferred_tag.len()
                    && language_tag[preferred_tag.len()] == u16::from(b'-')
                    && equals_ignoring_ascii_case(&language_tag[..preferred_tag.len()], preferred_tag))
        })
    })

    // Evaluates to "false" otherwise.
}

/// Whether the conditional processing attributes of the SVG graphics element `element` evaluate to true.
pub(crate) fn conditional_processing_attributes_evaluate_to_true(element: Element<'_>) -> bool {
    // If the attribute is not present, then it implicitly evaluates to "true".
    if let Some(required_extensions) = attribute_in_no_namespace(element, ak::fly_string_raw!("requiredExtensions"))
        && !required_extensions_evaluate_to_true(&code_units(required_extensions.units()))
    {
        return false;
    }
    if let Some(system_language) = attribute_in_no_namespace(element, ak::fly_string_raw!("systemLanguage"))
        && !system_language_evaluates_to_true(&code_units(system_language.units()))
    {
        return false;
    }
    true
}

/// The attribute change steps that every SVG graphics element has for an attribute in no namespace.
pub(crate) fn graphics_element_attribute_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
) {
    if !matches!(
        name.local_name().raw_identity(),
        ak::fly_string_raw!("requiredExtensions") | ak::fly_string_raw!("systemLanguage")
    ) {
        return;
    }
    // NB: Whether the conditional processing attributes evaluate to true decides whether the element has a box.
    record_element_facts(main_thread, element, ELEMENT_FACTS_BOX_KIND);
    set_needs_layout_tree_update(main_thread, element, LayoutTreeUpdateReason::StyleChange);
}
