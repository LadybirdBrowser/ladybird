/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::box_kinds::is_in_never_rendered_subtree;
use crate::dom::cssom_view::document_element;
use crate::dom::element::as_element;
use crate::dom::hooks::{self, FocusStep};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::focus::tabindex_value;
use crate::html::form_controls::is_actually_disabled;
use crate::html::hyperlink::xlink_href_value;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

fn meets_focusable_area_rendering_requirements(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    hooks::focus_step(main_thread, element, FocusStep::MeetsFocusableAreaRenderingRequirements).0
}

fn forms_link(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let class_id = element.class_id();
    let element = as_element(main_thread, element);
    if class_id == NodeClassId::SVGAElement {
        return attribute(element, ak::fly_string_raw!("href")).is_some() || xlink_href_value(element).is_some();
    }
    (class_id == NodeClassId::HTMLAnchorElement || class_id == NodeClassId::HTMLAreaElement)
        && attribute(element, ak::fly_string_raw!("href")).is_some()
}

/// https://svgwg.org/svg2-draft/interact.html#Focus
fn is_focusable(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // The following SVG elements are focusable in an interactive document. [...] For the purpose of the HTML focus
    // model, interactive user agents must treat them as focusable areas whose tabindex focus flag should be set:
    // - the document root element
    if document_element(element.document()) == Some(element) {
        return meets_focusable_area_rendering_requirements(main_thread, element);
    }

    // - any directly rendered element with a valid integer ‘tabindex’ attribute
    // NB: A never-rendered element and its descendants are never directly rendered.
    if is_in_never_rendered_subtree(element.read(main_thread)) {
        return false;
    }
    if tabindex_value(main_thread, element).is_some()
        && !is_actually_disabled(main_thread, element)
        && meets_focusable_area_rendering_requirements(main_thread, element)
    {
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
    let is_valid_link = forms_link(main_thread, element)
        && !core::iter::successors(element.parent(), |ancestor| ancestor.parent())
            .take_while(|ancestor| ancestor.is_element())
            .any(|ancestor| forms_link(main_thread, ancestor));
    is_valid_link && meets_focusable_area_rendering_requirements(main_thread, element)
}

/// Whether `element`, an SVG element, is focusable.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_is_focusable(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    is_focusable(&mut main_thread, element)
}
