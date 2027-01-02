/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The meta element, https://html.spec.whatwg.org/multipage/semantics.html#the-meta-element

use ak::{Utf16FlyString, Utf16StringUnits};

use super::declarative_refresh::shared_declarative_refresh_steps;
use super::navigable_container::report_container_state_of_child_navigables;
use super::presentational_hints::attribute;
use super::presentational_hints::attribute_in_no_namespace;
use crate::css::color_resolution::Rgba;
use crate::css::parser::value_parser::parse_standalone_property_value;
use crate::css::property_metadata::property_id;
use crate::css::style::bridge::host_record_identity;
use crate::css::style::document_style::set_supported_color_schemes;
use crate::css::style::engine_calls::with_engine;
use crate::css::style::language_inputs;
use crate::css::style::sheet_input::host_of;
use crate::css::style_value::StyleValueData;
use crate::css::style_value_arc::StyleValueArc;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::cssom_view::{document_element, forced_read};
use crate::dom::element::as_element;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::html::base::is_in_a_document_tree;
use crate::html::html_element::the_html_element;
use crate::html::script::strip_leading_and_trailing_ascii_whitespace;
use crate::html::source_set::media_matches_the_environment;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::OnMainThread;
use crate::stage::TreeChange;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;
use libwebcommon_rust::referrer_policy::{DEFAULT_REFERRER_POLICY, ReferrerPolicy};

/// The standard metadata names that the meta elements of a document act on as they come, go and change.
/// https://html.spec.whatwg.org/multipage/semantics.html#standard-metadata-names
#[derive(Clone, Copy, PartialEq, Eq)]
enum MetadataName {
    ThemeColor,
    ColorScheme,
    Referrer,
}

impl MetadataName {
    fn from_units(name: Utf16StringUnits<'_>) -> Option<Self> {
        if name.eq_ignore_ascii_case("theme-color") {
            Some(Self::ThemeColor)
        } else if name.eq_ignore_ascii_case("color-scheme") {
            Some(Self::ColorScheme)
        } else if name.eq_ignore_ascii_case("referrer") {
            Some(Self::Referrer)
        } else {
            None
        }
    }
}

/// https://html.spec.whatwg.org/multipage/semantics.html#pragma-directives
#[derive(Clone, Copy, PartialEq, Eq)]
enum HttpEquivAttributeState {
    ContentLanguage,
    EncodingDeclaration,
    DefaultStyle,
    Refresh,
    SetCookie,
    XUACompatible,
    ContentSecurityPolicy,
}

impl HttpEquivAttributeState {
    fn from_units(value: Utf16StringUnits<'_>) -> Option<Self> {
        [
            ("content-language", Self::ContentLanguage),
            ("content-type", Self::EncodingDeclaration),
            ("default-style", Self::DefaultStyle),
            ("refresh", Self::Refresh),
            ("set-cookie", Self::SetCookie),
            ("x-ua-compatible", Self::XUACompatible),
            ("content-security-policy", Self::ContentSecurityPolicy),
        ]
        .into_iter()
        .find(|(keyword, _)| value.eq_ignore_ascii_case(keyword))
        .map(|(_, state)| state)
    }
}

/// The metadata name of `element`, the value of its name attribute, where it is one the element acts on.
fn metadata_name(main_thread: &MainThread<'_>, element: NodeRef) -> Option<MetadataName> {
    let element = as_element(main_thread, element);
    attribute_in_no_namespace(element, ak::fly_string_raw!("name"))
        .and_then(|name| MetadataName::from_units(name.units()))
}

/// Has the document of `element` take in the metadata the element gives with its name, which `old_name`, the name it
/// had before a change, if any, may have given too.
fn update_metadata(main_thread: &mut MainThread<'_>, element: NodeRef, old_name: Option<BorrowedString>) {
    match metadata_name(main_thread, element) {
        Some(MetadataName::ThemeColor) => obtain_theme_color(main_thread, element.document()),
        Some(MetadataName::ColorScheme) => obtain_supported_color_schemes(main_thread, element.document()),
        // 2. If element does not have a name attribute whose value is an ASCII case-insensitive match for "referrer",
        //    then return.
        Some(MetadataName::Referrer) => update_referrer_policy(main_thread, element),
        None => {}
    }

    match old_name.and_then(|old_name| MetadataName::from_units(old_name.units())) {
        Some(MetadataName::ThemeColor) => obtain_theme_color(main_thread, element.document()),
        Some(MetadataName::ColorScheme) => obtain_supported_color_schemes(main_thread, element.document()),
        // NOTE: For historical reasons, unlike other standard metadata names, the processing model for referrer is not
        //       responsive to element removals, and does not use tree order. Only the most-recently-inserted or
        //       most-recently-modified meta element in this state has an effect.
        Some(MetadataName::Referrer) | None => {}
    }
}

/// Has `document` take in the color schemes that its meta elements named color-scheme give.
/// https://html.spec.whatwg.org/multipage/semantics.html#meta-color-scheme
fn obtain_supported_color_schemes(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // 1. Let candidate elements be the list of all meta elements that meet the following criteria, in tree order:
    //     * the element is in a document tree;
    //     * the element has a name attribute, whose value is an ASCII case-insensitive match for color-scheme; and
    //     * the element has a content attribute.
    // 2. For each element in candidate elements:
    for element in document.descendants() {
        let Some(content) = content_of_candidate(main_thread, element, MetadataName::ColorScheme) else {
            continue;
        };

        // 1. Let parsed be the result of parsing a list of component values given the value of element's content
        //    attribute.
        let parsed = parse_property_value(document, property_id::COLOR_SCHEME, content.as_units());
        // 2. If parsed is a valid CSS 'color-scheme' property value, then return parsed.
        if let Some(value) = parsed
            && let StyleValueData::ColorScheme(color_scheme) = &*value
        {
            let names = color_scheme.schemes.as_slice().iter();
            let names = names.map(|name| Utf16FlyString::from_utf16(name.units())).collect();
            return set_supported_color_schemes(document, Some(names), color_scheme.only);
        }
    }

    // 3. Return null.
    set_supported_color_schemes(document, None, false);
}

/// The theme color of `document`, or transparent where the page has none.
/// https://html.spec.whatwg.org/multipage/semantics.html#meta-theme-color
pub(crate) fn theme_color(main_thread: &mut MainThread<'_>, document: NodeRef) -> Rgba {
    // 1. Let candidate elements be the list of all meta elements that meet the following criteria, in tree order:
    //     * the element is in a document tree;
    //     * the element has a name attribute, whose value is an ASCII case-insensitive match for theme-color; and
    //     * the element has a content attribute.
    // 2. For each element in candidate elements:
    for element in document.descendants() {
        let Some(content) = content_of_candidate(main_thread, element, MetadataName::ThemeColor) else {
            continue;
        };

        // 1. If element has a media attribute and the value of element's media attribute does not match the
        //    environment, then continue.
        let media = attribute(as_element(main_thread, element), ak::fly_string_raw!("media"));
        if let Some(media) = media.map(StringField::to_utf16_string)
            && !media_matches_the_environment(document, &media)
        {
            continue;
        }

        // 2. Let value be the result of stripping leading and trailing ASCII whitespace from the value of element's
        //    content attribute.
        let value = strip_leading_and_trailing_ascii_whitespace(content.as_units());

        // 3. Let color be the result of parsing value.
        let Some(color) = parse_property_value(document, property_id::COLOR, value) else {
            continue;
        };

        // 4. If color is not failure, then return color.
        // NB: A parsed color property value that is no color is a CSS-wide keyword, or holds var().
        // The parsed value is no computed one, so it resolves against the root element's style the way that style
        // computes its own values, lengths included.
        let root_element_style_record = the_html_element(document)
            .and_then(|html| as_element(main_thread, html).installed_style())
            .map_or(0, host_record_identity);
        let host = host_of(document);
        let read = host.begun_read_of_script_call(forced_read());
        if let Some(color) = with_engine(read, host, |engine| {
            engine.color_against_style_record(root_element_style_record, &color)
        }) {
            return color;
        }
    }

    // 3. Return nothing(the page has no theme color).
    Rgba { r: 0, g: 0, b: 0, a: 0 }
}

fn obtain_theme_color(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let color = theme_color(main_thread, document);
    hooks::theme_color_changed(main_thread, document, color);
}

/// https://html.spec.whatwg.org/multipage/semantics.html#meta-referrer
fn update_referrer_policy(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. If element is not in a document tree, then return.
    if !is_in_a_document_tree(element) {
        return;
    }

    if let Some(policy) = referrer_policy_of(main_thread, element) {
        let document = element.document();
        document
            .document_core()
            .a_meta_element_has_set_the_referrer_policy
            .set(true);
        hooks::set_referrer_policy(main_thread, document, policy);
        report_container_state_of_child_navigables(main_thread, document);
    }
}

/// Whether the meta elements of `document` give it its referrer policy, `policy`, once more as they are inserted one
/// after the other. They don't if script has changed them in another order, or removed the one that decides.
pub fn referrer_policy_follows_from_meta_elements(
    cx: impl OnMainThread,
    document: &NodeCell,
    policy: ReferrerPolicy,
) -> bool {
    let (main_thread, document) = main_thread_and_node(cx, document);
    let meta_elements = document
        .descendants()
        .filter(|&element| element.class_id() == NodeClassId::HTMLMetaElement)
        .filter(|&element| metadata_name(&main_thread, element) == Some(MetadataName::Referrer));
    let policies = meta_elements.filter_map(|element| referrer_policy_of(&main_thread, element));
    let has_been_set_by_one = &document.document_core().a_meta_element_has_set_the_referrer_policy;
    match policies.last() {
        Some(last_policy) => has_been_set_by_one.get() && last_policy == policy,
        None => !has_been_set_by_one.get(),
    }
}

/// Steps 3 to 6 of https://html.spec.whatwg.org/multipage/semantics.html#meta-referrer
fn referrer_policy_of(main_thread: &MainThread<'_>, element: NodeRef) -> Option<ReferrerPolicy> {
    // 3. If element does not have a content attribute, or that attribute's value is the empty string, then return.
    let content = {
        let element = as_element(main_thread, element);
        match attribute_in_no_namespace(element, ak::fly_string_raw!("content")) {
            Some(content) if !content.is_empty() => content.to_utf16_string(),
            _ => return None,
        }
    };

    // 4. Let value be the value of element's content attribute, converted to ASCII lowercase.
    let value = content.as_units();

    // 5. If value is one of the values given in the first column of the following table, then set value to the value
    //    given in the second column:
    if value.eq_ignore_ascii_case("never") {
        Some(ReferrerPolicy::NoReferrer)
    } else if value.eq_ignore_ascii_case("default") {
        Some(DEFAULT_REFERRER_POLICY)
    } else if value.eq_ignore_ascii_case("always") {
        Some(ReferrerPolicy::UnsafeUrl)
    } else if value.eq_ignore_ascii_case("origin-when-crossorigin") {
        Some(ReferrerPolicy::OriginWhenCrossOrigin)
    }
    // 6. If value is a referrer policy, then set element's node document's policy container's referrer policy to
    //    policy.
    else {
        ReferrerPolicy::from_keyword(value)
    }
}

/// `value` as a value of the property `property`, if it is one.
fn parse_property_value(document: NodeRef, property: u16, value: Utf16StringUnits<'_>) -> Option<StyleValueArc> {
    let in_quirks_mode = document.document_core().in_quirks_mode();
    parse_standalone_property_value(in_quirks_mode, false, property, Default::default(), value.into())
}

/// The value of the content attribute of `element`, if it is a meta element named `name` that has one.
fn content_of_candidate(main_thread: &MainThread<'_>, element: NodeRef, name: MetadataName) -> Option<ak::Utf16String> {
    if element.class_id() != NodeClassId::HTMLMetaElement || metadata_name(main_thread, element) != Some(name) {
        return None;
    }
    content_attribute(main_thread, element)
}

/// The value of the content attribute of `element`, as getting an attribute by name finds it, if it has one.
fn content_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> Option<ak::Utf16String> {
    let element = as_element(main_thread, element);
    attribute(element, ak::fly_string_raw!("content")).map(StringField::to_utf16_string)
}

/// The candidate of the Content language state, the first run of code units of `input` that are not ASCII whitespace
/// after any ASCII whitespace that leads it.
fn content_language_candidate(input: Utf16StringUnits<'_>) -> Option<ak::Utf16String> {
    fn candidate<T: Copy + Into<u16>>(input: &[T]) -> &[T] {
        // 4. Let position point at the first character of input.
        // 5. Skip ASCII whitespace within input given position.
        let start = input
            .iter()
            .position(|&unit| !is_ascii_whitespace(unit.into()))
            .unwrap_or(input.len());
        // 6. Collect a sequence of code points that are not ASCII whitespace from input given position.
        let length = input[start..]
            .iter()
            .position(|&unit| is_ascii_whitespace(unit.into()))
            .unwrap_or(input.len() - start);
        &input[start..start + length]
    }

    // 7. Let candidate be the string that resulted from the previous step.
    let candidate = match input {
        Utf16StringUnits::Ascii(units) => ak::Utf16String::from_ascii(candidate(units)),
        Utf16StringUnits::Latin1(units) => ak::Utf16String::from_latin1(candidate(units)),
        Utf16StringUnits::Utf16(units) => ak::Utf16String::from_utf16(candidate(units)),
    };

    // 8. If candidate is the empty string, return.
    (!candidate.is_empty()).then_some(candidate)
}

/// The insertion steps of a meta element.
pub(crate) fn insertion_steps(main_thread: &mut MayRunScript<'_>, inserted_node: NodeRef) {
    update_metadata(main_thread, inserted_node, None);

    // https://html.spec.whatwg.org/multipage/semantics.html#pragma-directives
    // When a meta element is inserted into the document, if its http-equiv attribute is present and represents one of
    // the above states, then the user agent must run the algorithm appropriate for that state, as described in the
    // following list:
    if !is_in_a_document_tree(inserted_node) {
        return;
    }

    let http_equiv = {
        let element = as_element(main_thread, inserted_node);
        attribute_in_no_namespace(element, ak::fly_string_raw!("http-equiv"))
            .and_then(|http_equiv| HttpEquivAttributeState::from_units(http_equiv.units()))
    };
    let Some(http_equiv) = http_equiv else {
        return;
    };

    match http_equiv {
        HttpEquivAttributeState::EncodingDeclaration => {
            // https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-content-type
            // The Encoding declaration state is just an alternative form of setting the charset attribute: it is a
            // character encoding declaration. This state's user agent requirements are all handled by the parsing
            // section of the specification.
        }
        HttpEquivAttributeState::Refresh => {
            // https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-refresh
            // 1. If the meta element has no content attribute, or if that attribute's value is the empty string, then
            //    return.
            // 2. Let input be the value of the element's content attribute.
            let Some(input) = content_attribute(main_thread, inserted_node).filter(|input| !input.is_empty()) else {
                return;
            };

            // 3. Run the shared declarative refresh steps with the meta element's node document, input, and the meta
            //    element.
            shared_declarative_refresh_steps(inserted_node.document(), input.as_units(), Some(inserted_node));
        }
        HttpEquivAttributeState::SetCookie => {
            // https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-set-cookie
            // This pragma is non-conforming and has no effect.
            // User agents are required to ignore this pragma.
        }
        HttpEquivAttributeState::XUACompatible => {
            // https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-x-ua-compatible
            // In practice, this pragma encourages Internet Explorer to more closely follow the specifications.
            // For meta elements with an http-equiv attribute in the X-UA-Compatible state, the content attribute must
            // have a value that is an ASCII case-insensitive match for the string "IE=edge".
            // User agents are required to ignore this pragma.
        }
        HttpEquivAttributeState::ContentLanguage => {
            // https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-content-language
            // 1. If the meta element has no content attribute, then return.
            let Some(content) = content_attribute(main_thread, inserted_node) else {
                return;
            };

            // 2. If the element's content attribute contains a U+002C COMMA character (,), then return.
            let has_comma = match content.as_units() {
                Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.contains(&b','),
                Utf16StringUnits::Utf16(units) => units.contains(&u16::from(b',')),
            };
            if has_comma {
                return;
            }

            // 3. Let input be the value of the element's content attribute.
            let Some(candidate) = content_language_candidate(content.as_units()) else {
                return;
            };

            // 9. Set the pragma-set default language to candidate.
            let document = inserted_node.document();
            document.document_core().set_pragma_set_default_language(candidate);
            let document_element = document_element(document).expect("the meta element is in the document tree");
            language_inputs::invalidate_style_after_language_change(main_thread, document_element);
        }
        HttpEquivAttributeState::ContentSecurityPolicy => {
            // https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-content-security-policy
            // This pragma enforces a Content Security Policy on a Document. [CSP]
            // 1. If the meta element is not a child of a head element, return.
            if !inserted_node
                .parent()
                .is_some_and(|parent| parent.class_id().is_a(NodeClassId::HTMLHeadElement))
            {
                return;
            }

            // 2. If the meta element has no content attribute, or if that attribute's value is the empty string, then
            //    return.
            let Some(input) = content_attribute(main_thread, inserted_node).filter(|input| !input.is_empty()) else {
                return;
            };

            // NB: The document's policy container takes steps 3 to 5.
            let document = inserted_node.document();
            hooks::enforce_meta_content_security_policy(main_thread, document, &input);
            report_container_state_of_child_navigables(main_thread, document);
        }
        HttpEquivAttributeState::DefaultStyle => {
            // FIXME: Implement the Default style state.
        }
    }
}

/// What the insertion steps of a meta element come to in a loaded page. A pragma directive does what it does once, so the
/// document has its pragma-set default language, its Content Security Policies and the refresh it waits for already.
///
/// NB: The last element in tree order that names a referrer policy decides it here, but the one that was inserted or
///     changed last did in the page. A page where the two differ must not be saved.
pub(crate) fn insertion_steps_in_loaded_page(main_thread: &mut MayRunScript<'_>, inserted_node: NodeRef) {
    update_metadata(main_thread, inserted_node, None);
}

/// The removing steps of a meta element.
pub(crate) fn removing_steps(
    tree: &mut TreeChange<'_, '_>,
    removed_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    update_metadata(tree, removed_node, None);
}

/// The attribute change steps of a meta element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    // NB: A change to the name can take the element out of the metadata its old name gave.
    let old_name = old_value.filter(|_| name.local_name().raw_identity() == ak::fly_string_raw!("name"));
    update_metadata(main_thread, element, old_name);
}
