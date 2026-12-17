/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Scrolling a target into view, whose scrolls the cells of the scrolls of navigables perform.

use libcompositing_rust::css_pixels::CssPixelPoint;
use libjs_rust::api::{MarkedVec, Value, Vm};
use libweb_rust::dom::cssom_view::{self, ScrollLayoutUpdate};
use libweb_rust::dom::range::RangeCell;
use libweb_rust::html::scroll_into_view::{
    ScrollIntoViewAlignment, ScrollIntoViewMode, ScrollIntoViewSteps, ScrollIntoViewTarget,
};

use super::{NodeCell, ScrollBehavior, on_main_thread, scrolling_of_document};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::promise::get_promise_for_wait_for_all;
use crate::bindings::services::web_bindings_relevant_settings_object_of_node_document;
use crate::bindings::world::{self, StoredPromise};

fn cell_pointer(node: &NodeCell) -> *mut core::ffi::c_void {
    (&raw const *node).cast_mut().cast()
}

/// The relevant realm of the node document of `node`.
fn realm_of_node_document(node: &NodeCell) -> libjs_rust::api::Gc<libjs_rust::api::Realm> {
    // SAFETY: The node is live, and so is the relevant settings object of its document.
    unsafe {
        CppEnvironmentSettingsObject::from_raw(web_bindings_relevant_settings_object_of_node_document(cell_pointer(
            node,
        )))
    }
    .realm()
}

struct Steps<'vm> {
    behavior: ScrollBehavior,
    ancestor_promises: MarkedVec<'vm, StoredPromise>,
}

impl ScrollIntoViewSteps for Steps<'_> {
    fn visual_viewport(&self, document: &NodeCell) -> (CssPixelPoint, f64, f64) {
        let scrolling = scrolling_of_document(document).expect("a document scrolled into view has a navigable");
        let active_document = scrolling
            .active_document()
            .expect("the navigable of a document has it as its active document");
        let visual_viewport = active_document.visual_viewport();
        (
            visual_viewport.offset(),
            visual_viewport.width_value(),
            visual_viewport.height_value(),
        )
    }

    fn is_same_origin(&self, document: &NodeCell, other: &NodeCell) -> bool {
        // SAFETY: The documents are live.
        unsafe { crate::dom::document::web_dom_document_is_same_origin(cell_pointer(document), cell_pointer(other)) }
    }

    fn perform_a_scroll(&mut self, document: &NodeCell, element: Option<&NodeCell>, position: CssPixelPoint) {
        let Some(scrolling) = scrolling_of_document(document) else {
            return;
        };
        let element = element.map(|element| {
            // SAFETY: The element is live.
            let cell = unsafe { CppCell::from_raw(cell_pointer(element)) };
            (cell, cssom_view::unique_id_of(on_main_thread(), element))
        });
        let promise = scrolling.perform_a_scroll(element, position, self.behavior, None);
        self.ancestor_promises.push(promise);
    }
}

/// https://drafts.csswg.org/cssom-view-1/#scroll-a-target-into-view
pub(crate) fn scroll_a_target_into_view(
    target: ScrollIntoViewTarget<'_>,
    behavior: ScrollBehavior,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
    container: Option<&NodeCell>,
    promise: Option<StoredPromise>,
    scroll_mode: ScrollIntoViewMode,
) {
    let target_node = match target {
        ScrollIntoViewTarget::Element(element) => element,
        ScrollIntoViewTarget::Range(range) => libweb_rust::dom::range::start_container(on_main_thread(), range),
    };
    // AD-HOC: This algorithm is also invoked by internal navigation and parser tasks, which do
    //         not necessarily have a JavaScript execution context. The scrolling algorithms create
    //         promises even when their caller does not request one, so provide the target Document's
    //         relevant settings object while those promises are created and resolved.
    with_temporary_execution_context(realm_of_node_document(target_node), || {
        let vm = Vm::of_this_thread();
        let mut steps = Steps {
            behavior,
            ancestor_promises: MarkedVec::new(vm),
        };
        libweb_rust::html::scroll_into_view::scroll_a_target_into_view(
            on_main_thread(),
            target,
            block,
            inline,
            container,
            scroll_mode,
            &mut steps,
        );

        // 4. Return scrollPromise, and run the remaining steps in parallel.
        // 5. Resolve scrollPromise when all Promises in ancestorPromises have settled.
        if let Some(promise) = promise {
            let ancestor_promises = MarkedVec::with_capacity(vm, steps.ancestor_promises.len());
            for ancestor_promise in steps.ancestor_promises.values().iter() {
                ancestor_promises.push(ancestor_promise.raw());
            }
            let all_promises = StoredPromise::from(get_promise_for_wait_for_all(
                vm,
                promise.realm(),
                &ancestor_promises.values(),
            ));
            promise.resolve(
                vm,
                all_promises.upon_fulfillment(vm, (), |_, (), _| Ok(world::Value::UNDEFINED)),
            );
        }
    });
}

/// The scrollIntoView() method steps from step 4 on, with the behavior, block and inline that the earlier steps take
/// from the options, and whether the container dictionary member of the options is "nearest".
/// https://drafts.csswg.org/cssom-view/#dom-element-scrollintoview
pub(crate) fn scroll_element_into_view(
    element: &NodeCell,
    behavior: ScrollBehavior,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
    container_is_nearest: bool,
    promise: Option<StoredPromise>,
    scroll_mode: ScrollIntoViewMode,
) {
    // 4. Let container be null.
    // 5. If the container dictionary member of options is "nearest", set container to the element.
    let container = container_is_nearest.then_some(element);

    // 7. If the element does not have any associated box, or is not available to user-agent features, then return a
    //    resolved Promise and abort the remaining steps.
    cssom_view::update_layout_for_scroll(on_main_thread(), element, ScrollLayoutUpdate::ScrollIntoView);
    with_temporary_execution_context(realm_of_node_document(element), || {
        if !cssom_view::has_layout_box(on_main_thread(), element) {
            if let Some(promise) = promise {
                promise.resolve(Vm::of_this_thread(), Value::UNDEFINED);
            }
            return;
        }

        // 8. Scroll the element into view with behavior, block, inline, and container. Let scrollPromise be the
        //    Promise returned from this step.
        scroll_a_target_into_view(
            ScrollIntoViewTarget::Element(element),
            behavior,
            block,
            inline,
            container,
            promise,
            scroll_mode,
        );

        // FIXME: 9. Optionally perform some other action that brings the element to the user’s attention.
    });
}

/// Scrolls `element` into view as scrollIntoView() does with `behavior`, `block` and `inline`, or where `element` is
/// null, scrolls the target `range` into view with them.
///
/// # Safety
///
/// The element or the range must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_scroll_into_view(
    element: Option<&NodeCell>,
    range: Option<&RangeCell>,
    behavior: ScrollBehavior,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
    scroll_mode: ScrollIntoViewMode,
) {
    match (element, range) {
        (Some(element), _) => scroll_element_into_view(element, behavior, block, inline, false, None, scroll_mode),
        (None, Some(range)) => scroll_a_target_into_view(
            ScrollIntoViewTarget::Range(range),
            behavior,
            block,
            inline,
            None,
            None,
            scroll_mode,
        ),
        (None, None) => unreachable!("a target is scrolled into view"),
    }
}
