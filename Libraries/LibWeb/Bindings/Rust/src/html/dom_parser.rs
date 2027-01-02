/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DOMParser, https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparser

use ak::Utf16String;
use libjs_rust::api::Trace;
use libsnapshot_rust::Snapshot;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::document_loading::{XmlScriptingSupport, parse_xml_document};
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::dom_node::{DomNode, check_validity};
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{MustNotThrow, WebIdlResult};
use crate::dom::document::{
    CppDocument, DOMStringOrElementCreationOptions, ElementCreationOptions, create_element_ns,
    set_origin_for_parse_html,
};
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparsersupportedtype
#[allow(
    non_camel_case_types,
    reason = "The bindings name the values like the C++ bindings do"
)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DOMParserSupportedType {
    Text_Html,
    Text_Xml,
    Application_Xml,
    Application_XhtmlXml,
    Image_SvgXml,
}

impl DOMParserSupportedType {
    fn as_str(self) -> &'static str {
        match self {
            Self::Text_Html => "text/html",
            Self::Text_Xml => "text/xml",
            Self::Application_Xml => "application/xml",
            Self::Application_XhtmlXml => "application/xhtml+xml",
            Self::Image_SvgXml => "image/svg+xml",
        }
    }
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparser
#[derive(Snapshot, Trace)]
pub(crate) struct DOMParser {}

impl Wrappable for DOMParser {}

impl DOMParser {
    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-domparser-constructor
    pub(crate) fn construct(_: &BrandedCallContext<'_>) -> WebIdlResult<Self> {
        // The new DOMParser() constructor steps are to do nothing.
        Ok(Self {})
    }

    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-domparser-parsefromstring
    pub(crate) fn parse_from_string(
        &self,
        cx: &BrandedCallContext<'_>,
        string: TrustedHTMLOrDOMString,
        r#type: DOMParserSupportedType,
    ) -> WebIdlResult<DomNode> {
        // NB: This uses the settings object of the realm of the call as this's relevant settings object, and its global
        //     object, in the principal realm, as this's relevant global object, as LibWeb always has.
        let settings_object = relevant_settings_object(cx.realm().global_object());
        let global = settings_object.global_object();

        // 1. Let compliantString be the result of invoking the Get Trusted Type compliant string algorithm with
        //    TrustedHTML, this's relevant global object, string, "DOMParser parseFromString", and "script".
        let compliant_string = get_trusted_type_compliant_string(
            cx.vm(),
            TrustedTypeName::TrustedHTML,
            global,
            &TrustedTypeOrString::from(string),
            &Utf16String::from_utf8("DOMParser parseFromString"),
            &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
        )?;

        // 2. Let document be a new Document, whose content type is type and URL is this's relevant global object's associated Document's URL.
        let associated_document = window_from_global_object(global)
            .expect("DOMParser is exposed only to Window")
            .associated_document();
        let is_html = r#type == DOMParserSupportedType::Text_Html;
        // AD-HOC: Creating an XMLDocument for the XML types matches the behavior of existing browsers.
        // Spec issue: https://github.com/whatwg/html/issues/11372
        let class_id = match is_html {
            true => NodeClassId::HTMLDocument,
            false => NodeClassId::XMLDocument,
        };
        let document = CppDocument::create(&associated_document, class_id, &associated_document.url());
        document.set_content_type(r#type.as_str());

        // 3. Switch on type:
        if is_html {
            // -> "text/html"
            // 1. Parse HTML from a string given document and compliantString.
            dom_bindings::parse_html_from_a_string(cx, document.cell(), &compliant_string, None);
        } else {
            // -> Otherwise
            // 1. Create an XML parser parser, associated with document, and with XML scripting support disabled.
            // 2. Parse compliantString using parser.
            // INTEROP: Lone surrogates in the string are replaced before the XML document is parsed.
            let source = compliant_string.to_utf8();
            let is_well_formed =
                parse_xml_document(cx, document.cell(), &source, XmlScriptingSupport::Disabled).is_ok();

            // 3. If the previous step resulted in an XML well-formedness or XML namespace well-formedness error, then:
            if !is_well_formed {
                // NOTE: The XML parsing can produce nodes before it hits an error, just remove them.
                dom_bindings::remove_all_children(cx, document.cell());

                // 1. Assert: document has no child nodes.
                assert!(!dom_bindings::has_child_nodes(cx, document.node().cell()));

                // 2. Let root be the result of creating an element given document, "parsererror", and "http://www.mozilla.org/newlayout/xml/parsererror.xml".
                // NB: The internal createElementNS steps create the same element, as it is not a custom element.
                let no_options = DOMStringOrElementCreationOptions::ElementCreationOptions(ElementCreationOptions {
                    custom_element_registry: None,
                    is: None,
                });
                let parse_error_namespace =
                    Utf16String::from_utf8("http://www.mozilla.org/newlayout/xml/parsererror.xml");
                let root = create_element_ns(
                    &document.node(),
                    cx,
                    Some(parse_error_namespace),
                    Utf16String::from_utf8("parsererror"),
                    no_options,
                )
                .must();

                // FIXME: 3. Optionally, add attributes or children to root to describe the nature of the parsing error.

                // 4. Append root to document.
                check_validity(dom_bindings::pre_insert(cx, document.node().cell(), root.cell(), None)).must();
            }
        }

        // AD-HOC: Setting the origin to match that of the associated document matches the behavior of existing browsers
        //         and avoids a crash, since we expect the origin to always be set.
        // Spec issue: https://github.com/whatwg/html/issues/11429
        set_origin_for_parse_html(cx, &document.node());

        // 4. Return document.
        Ok(document.node())
    }
}
