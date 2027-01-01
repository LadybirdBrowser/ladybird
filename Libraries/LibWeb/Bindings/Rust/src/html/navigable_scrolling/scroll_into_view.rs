/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Scrolling a target into view, whose scrolls the cells of the scrolls of navigables perform.

use libcompositing_rust::css_pixels::CssPixelPoint;
use libjs_rust::api::{MarkedVec, Trace, Value, Vm};
use libweb_rust::dom::cssom_view::{self, ScrollLayoutUpdate};
use libweb_rust::html::scroll_into_view::{
    ScrollIntoViewAlignment, ScrollIntoViewMode, ScrollIntoViewSteps, ScrollIntoViewTarget,
};

use super::{NodeCell, ScrollBehavior, on_main_thread, scrolling_of_document};
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{realm_of_node_document, with_temporary_execution_context};
use crate::bindings::promise::get_promise_for_wait_for_all;
use crate::bindings::world::{self, BrandedCallContext, PromiseSteps, StoredPromise};
use crate::dom::abstract_range::cell_of_range;
use crate::dom::static_range::StaticRange;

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
        let mut visual_viewport = active_document.visual_viewport();
        (
            visual_viewport.offset(),
            visual_viewport.width(),
            visual_viewport.height(),
        )
    }

    fn perform_a_scroll(&mut self, document: &NodeCell, element: Option<&NodeCell>, position: CssPixelPoint) {
        let Some(scrolling) = scrolling_of_document(document) else {
            return;
        };
        let element = element.map(|element| {
            (
                CppCell::of_node(element),
                cssom_view::unique_id_of(on_main_thread(), element),
            )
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
            promise.resolve(vm, all_promises.upon_fulfillment(vm, TargetScrolled));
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
        if !cssom_view::has_box_to_scroll_into_view(on_main_thread(), element) {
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

/// Scrolls `target` into view, an element as scrollIntoView() does with the options.
pub(super) fn scroll_into_view(
    target: ScrollIntoViewTarget<'_>,
    behavior: ScrollBehavior,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
    scroll_mode: ScrollIntoViewMode,
) {
    match target {
        ScrollIntoViewTarget::Element(element) => {
            scroll_element_into_view(element, behavior, block, inline, false, None, scroll_mode);
        }
        ScrollIntoViewTarget::Range(_) => {
            scroll_a_target_into_view(target, behavior, block, inline, None, None, scroll_mode);
        }
    }
}

/// Scrolls the caret at `offset` in `text` into view, as near as it takes, if it has a client rect.
pub(super) fn scroll_caret_into_view(text: &NodeCell, offset: u32) {
    // OPTIMIZATION: A live range would stay registered with the document until it is garbage collected, and every
    //               change to the DOM would have to adjust it until then.
    let caret = StaticRange::create(Vm::of_this_thread(), on_main_thread(), (text, offset), (text, offset));
    let range = cell_of_range(&caret);
    // NB: A cursor on an empty line has no client rect to bring into view, and the text control already shows it.
    if cssom_view::range_get_client_rects(on_main_thread(), range).is_empty() {
        return;
    }
    scroll_into_view(
        ScrollIntoViewTarget::Range(range),
        ScrollBehavior::Instant,
        ScrollIntoViewAlignment::Nearest,
        ScrollIntoViewAlignment::Nearest,
        ScrollIntoViewMode::Always,
    );
}

/// scroll_into_view(), for C++, of `element`.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_scroll_into_view(
    element: &NodeCell,
    behavior: ScrollBehavior,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
) {
    scroll_into_view(
        ScrollIntoViewTarget::Element(element),
        behavior,
        block,
        inline,
        ScrollIntoViewMode::Always,
    );
}

/// When all ancestorPromises have settled, https://drafts.csswg.org/cssom-view/#scroll-a-target-into-view
#[derive(Clone, Copy, Trace)]
struct TargetScrolled;

impl PromiseSteps for TargetScrolled {
    fn fulfilled<'p>(self, _: &BrandedCallContext<'p>, _: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        Ok(world::Value::UNDEFINED)
    }
}
