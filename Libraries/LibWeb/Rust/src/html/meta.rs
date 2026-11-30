/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The meta element, https://html.spec.whatwg.org/multipage/semantics.html#the-meta-element

use ak::Utf16StringUnits;

use super::presentational_hints::attribute;
use super::presentational_hints::equals_ignoring_case;
use crate::dom::element::Element;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal_ascii;
use crate::stage::MainThread;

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
        if equals_ignoring_case(name, "theme-color") {
            Some(Self::ThemeColor)
        } else if equals_ignoring_case(name, "color-scheme") {
            Some(Self::ColorScheme)
        } else if equals_ignoring_case(name, "referrer") {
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
        .find(|(keyword, _)| equals_ignoring_case(value, keyword))
        .map(|(_, state)| state)
    }
}

/// The value of the attribute of `element` in no namespace whose local name is `local_name`, as getting an attribute
/// by namespace and local name finds it.
/// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-namespace
fn attribute_in_no_namespace<'a>(element: Element<'a>, local_name: &str) -> Option<&'a StringField> {
    element
        .attributes()
        .iter()
        .find(|attribute| {
            attribute.name().namespace().is_none()
                && units_equal_ascii(attribute.name().local_name().units(), local_name)
        })
        .map(|attribute| attribute.value())
}

fn is_in_a_document_tree(element: NodeRef) -> bool {
    element.root().node_type() == NodeType::DOCUMENT_NODE
}

/// https://infra.spec.whatwg.org/#ascii-whitespace
fn is_ascii_whitespace(unit: u16) -> bool {
    matches!(unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

/// The metadata name of `element`, the value of its name attribute, where it is one the element acts on.
fn metadata_name(main_thread: &MainThread<'_>, element: NodeRef) -> Option<MetadataName> {
    let element = element
        .read(main_thread)
        .as_element()
        .expect("a meta element is an element");
    attribute_in_no_namespace(element, "name").and_then(|name| MetadataName::from_units(name.units()))
}

/// Has the document of `element` take in the metadata the element gives with its name, which `old_name`, the name it
/// had before a change, if any, may have given too.
fn update_metadata(main_thread: &mut MainThread<'_>, element: NodeRef, old_name: Option<BorrowedString>) {
    match metadata_name(main_thread, element) {
        Some(MetadataName::ThemeColor) => hooks::obtain_theme_color(main_thread, element.document()),
        Some(MetadataName::ColorScheme) => hooks::obtain_supported_color_schemes(main_thread, element.document()),
        // 2. If element does not have a name attribute whose value is an ASCII case-insensitive match for "referrer",
        //    then return.
        Some(MetadataName::Referrer) => update_referrer_policy(main_thread, element),
        None => {}
    }

    match old_name.and_then(|old_name| MetadataName::from_units(old_name.units())) {
        Some(MetadataName::ThemeColor) => hooks::obtain_theme_color(main_thread, element.document()),
        Some(MetadataName::ColorScheme) => hooks::obtain_supported_color_schemes(main_thread, element.document()),
        // NOTE: For historical reasons, unlike other standard metadata names, the processing model for referrer is not
        //       responsive to element removals, and does not use tree order. Only the most-recently-inserted or
        //       most-recently-modified meta element in this state has an effect.
        Some(MetadataName::Referrer) | None => {}
    }
}

/// https://html.spec.whatwg.org/multipage/semantics.html#meta-referrer
fn update_referrer_policy(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. If element is not in a document tree, then return.
    if !is_in_a_document_tree(element) {
        return;
    }

    // 3. If element does not have a content attribute, or that attribute's value is the empty string, then return.
    let content = {
        let element = element
            .read(main_thread)
            .as_element()
            .expect("a meta element is an element");
        match attribute_in_no_namespace(element, "content") {
            Some(content) if !content.is_empty() => content.to_utf16_string(),
            _ => return,
        }
    };

    // NB: The document's policy container takes steps 4 to 6.
    hooks::set_referrer_policy_from_meta_content(main_thread, element.document(), &content);
}

/// The value of the content attribute of `element`, as getting an attribute by name finds it, if it has one.
fn content_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> Option<ak::Utf16String> {
    let element = element
        .read(main_thread)
        .as_element()
        .expect("a meta element is an element");
    attribute(element, "content").map(StringField::to_utf16_string)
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
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    update_metadata(main_thread, inserted_node, None);

    // https://html.spec.whatwg.org/multipage/semantics.html#pragma-directives
    // When a meta element is inserted into the document, if its http-equiv attribute is present and represents one of
    // the above states, then the user agent must run the algorithm appropriate for that state, as described in the
    // following list:
    if !is_in_a_document_tree(inserted_node) {
        return;
    }

    let http_equiv = {
        let element = inserted_node
            .read(main_thread)
            .as_element()
            .expect("a meta element is an element");
        attribute_in_no_namespace(element, "http-equiv")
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
            hooks::run_shared_declarative_refresh_steps(main_thread, inserted_node, &input);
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
            hooks::set_pragma_set_default_language(main_thread, inserted_node.document(), &candidate);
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
            hooks::enforce_meta_content_security_policy(main_thread, inserted_node.document(), &input);
        }
        HttpEquivAttributeState::DefaultStyle => {
            // FIXME: Implement the Default style state.
        }
    }
}

/// The removing steps of a meta element.
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    update_metadata(main_thread, removed_node, None);
}

/// The attribute change steps of a meta element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    // NB: A change to the name can take the element out of the metadata its old name gave.
    let old_name = old_value.filter(|_| units_equal_ascii(name.local_name().units(), "name"));
    update_metadata(main_thread, element, old_name);
}
