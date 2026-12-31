/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The body element, https://html.spec.whatwg.org/multipage/sections.html#the-body-element

use crate::css::element_states::{is_being_activated, matches_link, matches_visited};
use crate::css::parser::color_parser::make_legacy_color;
use crate::css::property_metadata::property_id;
use crate::css::style::presentational_hints::republish_presentational_hints;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style_value_arc::StyleValueArc;
use crate::dom::element_steps::PresentationalHints;
use crate::dom::entry_node::EntryNode;
use crate::dom::tree::shadow_including_inclusive_descendants;
use ak::Utf16StringUnits;

use super::html_html_element::publish_body_construction_facts;
use super::html_html_element::publish_whether_element_is_body;
use super::microsyntaxes::code_units;
use super::microsyntaxes::parse_legacy_color_value;
use super::presentational_hints::attribute;
use crate::dom::attributes::changed_attribute_value;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::cssom_view::document_element;
use crate::dom::event_handlers;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::replace::replace;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::html::html_element::the_html_element;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

/// The local names of the event handler content attributes of the WindowEventHandlers interface mixin, which a body
/// element and a frameset element have as the event handlers of the window of their node document.
/// https://html.spec.whatwg.org/multipage/webappapis.html#windoweventhandlers
pub(super) const WINDOW_EVENT_HANDLER_CONTENT_ATTRIBUTES: [&[u8]; 20] = [
    b"onafterprint",
    b"onbeforeprint",
    b"onbeforeunload",
    b"ongamepadconnected",
    b"ongamepaddisconnected",
    b"onhashchange",
    b"onlanguagechange",
    b"onmessage",
    b"onmessageerror",
    b"onoffline",
    b"ononline",
    b"onpagehide",
    b"onpagereveal",
    b"onpageshow",
    b"onpageswap",
    b"onpopstate",
    b"onrejectionhandled",
    b"onstorage",
    b"onunhandledrejection",
    b"onunload",
];

/// The colors of the links of a document, as red, green, blue and alpha, where a body element gives them.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LinkColors {
    link: Option<[u8; 4]>,
    visited: Option<[u8; 4]>,
    active: Option<[u8; 4]>,
}

fn link_colors(document: NodeRef) -> LinkColors {
    let style = document.document_core().style().get();
    style.map_or_else(LinkColors::default, |style| style.link_colors.get())
}

fn set_link_colors(main_thread: &mut MainThread<'_>, document: NodeRef, colors: LinkColors) {
    if link_colors(document) == colors {
        return;
    }
    document.document_core().style().ensure().link_colors.set(colors);
    for node in shadow_including_inclusive_descendants(document) {
        if matches_link(main_thread, node) || matches_visited() {
            republish_presentational_hints(main_thread, node);
        }
    }
}

pub(crate) fn has_link_colors(document: NodeRef) -> bool {
    link_colors(document) != LinkColors::default()
}

/// Whether the body of the document of `element` gives `element` the color of a link.
pub(crate) fn has_link_color_hints(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    has_link_colors(element.document()) && (matches_link(main_thread, element) || matches_visited())
}

/// https://html.spec.whatwg.org/multipage/rendering.html#the-page
pub(crate) fn append_link_color_hints(main_thread: &MainThread<'_>, element: NodeRef, hints: &mut PresentationalHints) {
    if !has_link_color_hints(main_thread, element) {
        return;
    }
    let colors = link_colors(element.document());
    let mut append = |color: Option<[u8; 4]>| {
        if let Some(color) = color {
            hints.set(property_id::COLOR, StyleValueArc::new(make_legacy_color(color, None)));
        }
    };

    // When a body element has a link attribute, its value is expected to be parsed using the rules for parsing a legacy
    // color value, and if that does not return failure, the user agent is expected to treat the attribute as a
    // presentational hint setting the 'color' property of any element in the Document matching the :link pseudo-class
    // to the resulting color.
    if matches_link(main_thread, element) {
        append(colors.link);
    }

    // When a body element has a vlink attribute, its value is expected to be parsed using the rules for parsing a
    // legacy color value, and if that does not return failure, the user agent is expected to treat the attribute as a
    // presentational hint setting the 'color' property of any element in the Document matching the :visited
    // pseudo-class to the resulting color.
    if matches_visited() {
        append(colors.visited);
    }

    // When a body element has an alink attribute, its value is expected to be parsed using the rules for parsing a
    // legacy color value, and if that does not return failure, the user agent is expected to treat the attribute as a
    // presentational hint setting the 'color' property of any element in the Document matching the :active pseudo-class
    // and either the :link pseudo-class or the :visited pseudo-class to the resulting color.
    if is_being_activated(element) {
        append(colors.active);
    }
}

/// The attribute change steps of a body element, for its link colors and the event handlers of its window.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    // NB: These match the local name of the attribute, whatever its namespace.
    let Utf16StringUnits::Ascii(local_name) = name.local_name().units() else {
        return;
    };
    let document = element.document();
    if matches!(local_name, b"link" | b"alink" | b"vlink") {
        // NB: This can run script, which can change the colors and the tree, so it comes before anything reads them.
        flush_deferred_style_change_event(main_thread, document);
    }
    let mut link_colors = link_colors(document);
    let link_color = match local_name {
        // https://html.spec.whatwg.org/multipage/rendering.html#the-page:rules-for-parsing-a-legacy-colour-value-3
        b"link" => Some(&mut link_colors.link),
        // https://html.spec.whatwg.org/multipage/rendering.html#the-page:rules-for-parsing-a-legacy-colour-value-5
        b"alink" => Some(&mut link_colors.active),
        // https://html.spec.whatwg.org/multipage/rendering.html#the-page:rules-for-parsing-a-legacy-colour-value-4
        b"vlink" => Some(&mut link_colors.visited),
        _ => None,
    };
    if let Some(link_color) = link_color {
        // NB: A body element without the attribute gives no color, as the empty string does.
        *link_color = changed_attribute_value(main_thread, element, name, |value| {
            parse_legacy_color_value(&code_units(value.units()))
        })
        .flatten();
        set_link_colors(main_thread, document, link_colors);
        return;
    }
    if WINDOW_EVENT_HANDLER_CONTENT_ATTRIBUTES.contains(&local_name) {
        let value = changed_attribute_value(main_thread, element, name, |value| value.raw());
        event_handlers::element_event_handler_attribute_changed(
            main_thread,
            element,
            event_handlers::EventHandlerContentAttributes::GlobalAndWindow,
            name.local_name().raw_identity(),
            value,
        );
    }
}

pub(crate) fn moving_steps(
    tree: &mut TreeChange<'_, '_>,
    element: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
) {
    // NB: Moving a body element within its parent can change the default target of keyboard events.
    hooks::keyboard_scroll_dom_tree_changed(tree, element);

    if is_subtree_root == IsSubtreeRoot::No {
        return;
    }
    // NB: A move runs no children changed steps for the html element.
    let new_parent = element.parent().filter(|&parent| parent != old_ancestor);
    for parent in [Some(old_ancestor), new_parent].into_iter().flatten() {
        if parent.class_id() == NodeClassId::HTMLHtmlElement {
            publish_body_construction_facts(tree, parent);
        }
    }
    // NB: The element may have left the html element.
    publish_whether_element_is_body(tree, element);
}

/// The members of Document that reflect content attributes of its body element.
/// https://html.spec.whatwg.org/multipage/obsolete.html#Document-partial
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentBodyColor {
    Fg,
    Link,
    Vlink,
    Alink,
    Bg,
}

impl DocumentBodyColor {
    /// The raw word of the interned name of the content attribute of the body element that the member reflects.
    fn content_attribute(self) -> BorrowedString<'static> {
        match self {
            Self::Fg => const { BorrowedString::constant("text") },
            Self::Link => const { BorrowedString::constant("link") },
            Self::Vlink => const { BorrowedString::constant("vlink") },
            Self::Alink => const { BorrowedString::constant("alink") },
            Self::Bg => const { BorrowedString::constant("bgcolor") },
        }
    }
}

/// The body element of `document`, where it is a body element rather than a frameset element.
fn body_element_that_is_no_frameset(document: NodeRef) -> Option<NodeRef> {
    body_element(document).filter(|body| !body.class_id().is_a(NodeClassId::HTMLFrameSetElement))
}

/// The getter steps of the member `color` of `document`, which return the value of the content attribute it reflects
/// of the body element, or the empty string where the body element is null or a frameset element.
/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-fgcolor
pub(crate) fn document_body_color(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    color: DocumentBodyColor,
) -> ak::Utf16String {
    body_element_that_is_no_frameset(document)
        .and_then(|body| body.read(main_thread).as_element())
        .and_then(|body| attribute(body, color.content_attribute().raw()))
        .map_or_else(ak::Utf16String::default, StringField::to_utf16_string)
}

/// The setter steps of the member `color` of `document`, which set the content attribute it reflects of the body
/// element, where that is a body element, to `value`.
/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-fgcolor
pub(crate) fn set_document_body_color(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    color: DocumentBodyColor,
    value: ak::Utf16String,
) {
    if let Some(body) = body_element_that_is_no_frameset(document) {
        set_an_attribute_value(main_thread, body, color.content_attribute(), value, None, None);
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-body-element-2
pub(crate) fn body_element(document: NodeRef) -> Option<NodeRef> {
    // The body element of a document is the first of the html element's children that is either a body element or a
    // frameset element, or null if there is no such element.
    let html = the_html_element(document)?;
    html.children().find(|&child| is_body_or_frameset(child))
}

pub(crate) fn is_body_or_frameset(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLBodyElement) || node.class_id().is_a(NodeClassId::HTMLFrameSetElement)
}

/// Why setting the body of a document throws.
pub enum SetBodyError {
    /// A "HierarchyRequestError" DOMException: the new value is not a body or frameset element.
    NotABodyOrFrameset,
    /// A "HierarchyRequestError" DOMException: the document has no document element.
    MissingDocumentElement,
    /// The exception that replacing or appending the new body throws.
    Insertion(PreInsertValidity),
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-body
pub(crate) fn set_document_body(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    new_body: Option<NodeRef>,
) -> Result<(), SetBodyError> {
    // 1. If the new value is not a body or frameset element, then throw a "HierarchyRequestError" DOMException.
    let Some(new_body) = new_body.filter(|&node| is_body_or_frameset(node)) else {
        return Err(SetBodyError::NotABodyOrFrameset);
    };

    // 3. Otherwise, if the body element is not null, then replace the body element with the new value within the body
    //    element's parent and return.
    let validity = if let Some(existing_body) = body_element(document) {
        let parent = existing_body.parent().expect("the body element has a parent");
        replace(main_thread, existing_body, new_body, parent)
    }
    // 4. If there is no document element, then throw a "HierarchyRequestError" DOMException.
    else if let Some(document_element) = document_element(document) {
        // 5. Append the new value to the document element.
        pre_insert(main_thread, new_body, document_element, None, &[new_body])
    } else {
        return Err(SetBodyError::MissingDocumentElement);
    };
    match validity {
        PreInsertValidity::Valid => Ok(()),
        validity => Err(SetBodyError::Insertion(validity)),
    }
}

/// The body element of `document`, or null, for C++.
/// https://html.spec.whatwg.org/multipage/dom.html#the-body-element-2
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_document_body_element(document: EntryNode<'_>) -> *const NodeCell {
    let (_, document) = document.enter();
    body_element(document).map_or(core::ptr::null(), |element| element.cell() as *const NodeCell)
}
