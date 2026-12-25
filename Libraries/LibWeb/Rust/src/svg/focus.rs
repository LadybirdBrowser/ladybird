/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::dom::cssom_view::document_element;
use crate::dom::element::as_element;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::hyperlink::xlink_href_value;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::stage::MainThread;

fn forms_link(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let class_id = element.class_id();
    let element = as_element(main_thread, element);
    if class_id == NodeClassId::SVGAElement {
        return attribute_in_no_namespace(element, ak::fly_string_raw!("href")).is_some()
            || xlink_href_value(element).is_some();
    }
    (class_id == NodeClassId::HTMLAnchorElement || class_id == NodeClassId::HTMLAreaElement)
        && attribute_in_no_namespace(element, ak::fly_string_raw!("href")).is_some()
}

/// https://svgwg.org/svg2-draft/interact.html#Focus
pub(crate) fn is_focusable_by_default(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // - the document root element
    if document_element(element.document()) == Some(element) {
        return true;
    }

    if element.class_id() != NodeClassId::SVGAElement {
        return false;
    }

    // In addition, all ‘a’ elements that are valid links are focusable, and their tabindex focus flag must be set
    // unless the user agent normally provides an alternative method of keyboard traversal of links.
    // https://svgwg.org/svg2-draft/linking.html#AElement
    // Links may not be nested; if an ‘a’ element is a descendent of another hyperlink element (whether in the SVG
    // namespace or another namespace), user agents must ignore its href attribute and treat it as inactive.
    forms_link(main_thread, element)
        && !element
            .ancestors()
            .take_while(|ancestor| ancestor.is_element())
            .any(|ancestor| forms_link(main_thread, ancestor))
}
