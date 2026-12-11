/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The body element, https://html.spec.whatwg.org/multipage/sections.html#the-body-element

use ak::Utf16StringUnits;

use super::microsyntaxes::code_units;
use super::microsyntaxes::parse_legacy_color_value;
use super::presentational_hints::attribute;
use super::title::body_element;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::event_handlers;
use crate::dom::hooks;
use crate::dom::hooks::LinkColor;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::stage::MainThread;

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

/// The attribute change steps of a body element, for its link colors and the event handlers of its window.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    // NB: These match the local name of the attribute, whatever its namespace.
    let Utf16StringUnits::Ascii(local_name) = name.local_name().units() else {
        return;
    };
    let link_color = match local_name {
        // https://html.spec.whatwg.org/multipage/rendering.html#the-page:rules-for-parsing-a-legacy-colour-value-3
        b"link" => Some(LinkColor::Normal),
        // https://html.spec.whatwg.org/multipage/rendering.html#the-page:rules-for-parsing-a-legacy-colour-value-5
        b"alink" => Some(LinkColor::Active),
        // https://html.spec.whatwg.org/multipage/rendering.html#the-page:rules-for-parsing-a-legacy-colour-value-4
        b"vlink" => Some(LinkColor::Visited),
        _ => None,
    };
    if let Some(kind) = link_color {
        // NB: A body element without the attribute gives no color, as the empty string does.
        let color = changed_attribute_value(main_thread, element, name, |value| {
            parse_legacy_color_value(&code_units(value.units()))
        })
        .flatten();
        hooks::set_link_color(main_thread, element.document(), kind, color);
        return;
    }
    if WINDOW_EVENT_HANDLER_CONTENT_ATTRIBUTES.contains(&local_name) {
        let value = changed_attribute_value(main_thread, element, name, |value| value.raw());
        // SAFETY: The name holds a reference to its local name for the call.
        let local_name = unsafe { BorrowedString::from_raw(name.local_name().raw_identity()) };
        event_handlers::element_event_handler_attribute_changed(
            main_thread,
            element,
            event_handlers::EventHandlerContentAttributes::GlobalAndWindow,
            &local_name,
            value,
        );
    }
}

/// What `read` reads of the value of the attribute of `element` whose namespace and local name are those of `name`,
/// the attribute that changed, or none where the element has no such attribute any more.
pub(super) fn changed_attribute_value<R>(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    read: impl FnOnce(&StringField) -> R,
) -> Option<R> {
    let element = element
        .read(main_thread)
        .as_element()
        .expect("only an element has attributes");
    element
        .attributes()
        .iter()
        .find(|attribute| {
            attribute.name().local_name().raw_identity() == name.local_name().raw_identity()
                && attribute.name().namespace().map(|namespace| namespace.raw_identity())
                    == name.namespace().map(|namespace| namespace.raw_identity())
        })
        .map(|attribute| read(attribute.value()))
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
    /// The name of the content attribute of the body element that the member reflects, and its raw word.
    fn content_attribute(self) -> (&'static str, usize) {
        const fn short_string(name: &str) -> usize {
            ak::utf16_short_string_raw(name).expect("the names of the color attributes of a body element are short")
        }
        const TEXT: usize = short_string("text");
        const LINK: usize = short_string("link");
        const VLINK: usize = short_string("vlink");
        const ALINK: usize = short_string("alink");
        const BGCOLOR: usize = short_string("bgcolor");
        match self {
            Self::Fg => ("text", TEXT),
            Self::Link => ("link", LINK),
            Self::Vlink => ("vlink", VLINK),
            Self::Alink => ("alink", ALINK),
            Self::Bg => ("bgcolor", BGCOLOR),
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
        .and_then(|body| attribute(body, color.content_attribute().0))
        .map_or_else(ak::Utf16String::default, StringField::to_utf16_string)
}

/// The setter steps of the member `color` of `document`, which set the content attribute it reflects of the body
/// element, where that is a body element, to `value`.
/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-fgcolor
pub(crate) fn set_document_body_color(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    color: DocumentBodyColor,
    value: ak::Utf16String,
) {
    if let Some(body) = body_element_that_is_no_frameset(document) {
        set_an_attribute_value(main_thread, body, color.content_attribute().1, value, 0, 0);
    }
}
