/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The body element, https://html.spec.whatwg.org/multipage/sections.html#the-body-element

use ak::Utf16StringUnits;

use super::microsyntaxes::code_units;
use super::microsyntaxes::parse_legacy_color_value;
use crate::dom::hooks;
use crate::dom::hooks::LinkColor;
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
        hooks::event_handler_content_attribute_changed(main_thread, element, name, value);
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
