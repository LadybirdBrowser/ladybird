/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scroll() and scrollBy() methods of Window, whose scrolls the cells of the scrolls of navigables perform.

use core::ffi::c_void;

use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels, FfiCssPixelPoint};
use libjs_rust::api::{Value, Vm};
use libweb_rust::dom::cssom_view::{ScrollBox, ScrollLayoutUpdate, normalize_non_finite_values};

use super::{ScrollBehavior, on_main_thread, scrolling_of_document};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::StoredPromise;

// NB: The clamps of scroll() narrow to single precision where the first argument of min() or max() has it, as these
//     did in C++.
fn min<T: PartialOrd>(a: T, b: T) -> T {
    if b < a { b } else { a }
}

fn max<T: PartialOrd>(a: T, b: T) -> T {
    if a < b { b } else { a }
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scroll
pub(crate) fn scroll(
    window: *mut c_void,
    left: Option<f64>,
    top: Option<f64>,
    behavior: ScrollBehavior,
    promise: Option<StoredPromise>,
    relative_displacement: Option<CssPixelPoint>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The window is live.
    let document = unsafe { CppWindow::from_raw(window) }.associated_document();

    // 4. If there is no viewport, return a resolved Promise and abort the remaining steps.
    // AD-HOC: Done here as step 1 requires the viewport.
    let Some(scrolling) = scrolling_of_document(document.cell()) else {
        if let Some(promise) = promise {
            promise.resolve(vm, Value::UNDEFINED);
        }
        return;
    };

    // 1. If invoked with one argument, follow these substeps:
    //    1. Let options be the argument.
    let document = scrolling
        .active_document()
        .expect("a navigable with a viewport has an active document");
    let mut viewport_rect = scrolling.facts().viewport_rect;

    // OPTIMIZATION: If we're scrolling to (0, 0), we don't need to do any of the overflow calculations.
    //               This also means we don't need to update layout in that case.
    // NB: Layout only ever clamps the scroll position, so a position of 0 is 0 after it too.
    let scrolls_to_origin =
        left.unwrap_or(viewport_rect.x.to_double()) == 0.0 && top.unwrap_or(viewport_rect.y.to_double()) == 0.0;
    if !scrolls_to_origin {
        // NB: Make sure layout is up-to-date before looking at the viewport and scrollable overflow metrics.
        scrolling.update_layout_for_scroll(&document, ScrollLayoutUpdate::WindowScroll);
        viewport_rect = scrolling.facts().viewport_rect;
    }
    let (viewport_x, viewport_y) = (viewport_rect.x.to_float(), viewport_rect.y.to_float());

    //    2. Let x be the value of the left dictionary member of options, if present, or the viewport’s current scroll
    //    position on the x axis otherwise.
    let x = left.unwrap_or(f64::from(viewport_x));

    //    3. Let y be the value of the top dictionary member of options, if present, or the viewport’s current scroll
    //       position on the y axis otherwise.
    let y = top.unwrap_or(f64::from(viewport_y));

    // 2. If invoked with two arguments, follow these substeps:
    // NB: The callers pass the two arguments as left and top.

    // 3. Normalize non-finite values for x and y.
    let mut x = normalize_non_finite_values(x);
    let mut y = normalize_non_finite_values(y);

    // AD-HOC: Step 4 is done at the start.

    // 5. Let viewport width be the width of the viewport excluding the width of the scroll bar, if any.
    let viewport_width = viewport_rect.width.to_float();

    // 6. Let viewport height be the height of the viewport excluding the height of the scroll bar, if any.
    let viewport_height = viewport_rect.height.to_float();

    if x != 0.0 || y != 0.0 {
        let (scrolling_area, rightward, downward) =
            ScrollBox::of_node(on_main_thread(), document.node(), document.node())
                .expect("a document with a viewport has a box")
                .scrolling_area();
        let (area_width, area_height) = (scrolling_area.width.to_float(), scrolling_area.height.to_float());

        // 7. -> If the viewport has rightward overflow direction
        //       Let x be max(0, min(x, viewport scrolling area width - viewport width)).
        //    -> If the viewport has leftward overflow direction
        //       Let x be min(0, max(x, viewport width - viewport scrolling area width)).
        x = if rightward {
            f64::from(max(0.0, min(x, f64::from(area_width - viewport_width)) as f32))
        } else {
            f64::from(min(0.0, max(x, f64::from(viewport_width - area_width)) as f32))
        };

        // 8. -> If the viewport has downward overflow direction
        //       Let y be max(0, min(y, viewport scrolling area height - viewport height)).
        //    -> If the viewport has upward overflow direction
        //       Let y be min(0, max(y, viewport height - viewport scrolling area height)).
        y = if downward {
            f64::from(max(0.0, min(y, f64::from(area_height - viewport_height)) as f32))
        } else {
            f64::from(min(0.0, max(y, f64::from(viewport_height - area_height)) as f32))
        };
    }

    // FIXME: 9. Let position be the scroll position the viewport would have by aligning the x-coordinate x of the viewport
    //           scrolling area with the left of the viewport and aligning the y-coordinate y of the viewport scrolling area
    //           with the top of the viewport.
    let position = CssPixelPoint::new(CssPixels::nearest_value_for(x), CssPixels::nearest_value_for(y));

    // 10. If position is the same as the viewport’s current scroll position, and the viewport does not have an ongoing
    //     smooth scroll, return a resolved Promise and abort the remaining steps.
    // NB: The compositor may keep the viewport elsewhere than this thread does, which the scroll then takes it back from.
    if position.x.to_float() == viewport_x
        && position.y.to_float() == viewport_y
        && !scrolling.box_may_leave_its_offset(document.viewport_id())
    {
        with_temporary_execution_context(document.realm(), || {
            if let Some(promise) = promise {
                promise.resolve(vm, Value::UNDEFINED);
            }
        });
        return;
    }

    // 11. Let document be the viewport’s associated Document.
    // NB: document is already defined above.

    // 12. Perform a scroll of the viewport to position, document’s root element as the associated element, if there is
    //     one, or null otherwise, and the scroll behavior being the value of the behavior dictionary member of options.
    //     Let scrollPromise be the Promise returned from this step.
    let scroll_promise = scrolling.perform_a_scroll(None, position, behavior, relative_displacement);
    if let Some(promise) = promise {
        promise.resolve(vm, scroll_promise);
    }
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scrollby
pub(crate) fn scroll_by(
    window: *mut c_void,
    left: Option<f64>,
    top: Option<f64>,
    behavior: ScrollBehavior,
    promise: Option<StoredPromise>,
) {
    // 1. If invoked with two arguments, follow these substeps:
    // NB: The callers pass the two arguments as left and top.

    // 2. Normalize non-finite values for the left and top dictionary members of options.
    let left = left.map_or(0.0, normalize_non_finite_values);
    let top = top.map_or(0.0, normalize_non_finite_values);

    // AD-HOC: The spec calls scroll() even for a zero distance, which aborts any ongoing smooth scroll. Pages rely
    //         on a zero-distance window.scrollBy() leaving that scroll alone.
    //         See https://github.com/w3c/csswg-drafts/issues/15400
    if left == 0.0 && top == 0.0 {
        if let Some(promise) = promise {
            promise.resolve(Vm::of_this_thread(), Value::UNDEFINED);
        }
        return;
    }

    // SAFETY: The window is live.
    let document = unsafe { CppWindow::from_raw(window) }.associated_document();
    // NB: scrollX and scrollY are read as of the current layout.
    let viewport_rect = scrolling_of_document(document.cell()).map(|scrolling| {
        let viewport_rect = scrolling.facts().viewport_rect;
        match scrolling.active_document() {
            Some(document) if viewport_rect.x != CssPixels::default() || viewport_rect.y != CssPixels::default() => {
                scrolling.update_layout_for_scroll(&document, ScrollLayoutUpdate::WindowScroll);
                scrolling.facts().viewport_rect
            }
            _ => viewport_rect,
        }
    });

    // 3. Add the value of scrollX to the left dictionary member.
    let left_option = left + viewport_rect.map_or(0.0, |rect| rect.x.to_double());

    // 4. Add the value of scrollY to the top dictionary member.
    let top_option = top + viewport_rect.map_or(0.0, |rect| rect.y.to_double());

    // 5. Return the Promise returned from scroll() after the method is invoked with options as the only argument.
    let relative_displacement =
        CssPixelPoint::new(CssPixels::nearest_value_for(left), CssPixels::nearest_value_for(top));
    scroll(
        window,
        Some(left_option),
        Some(top_option),
        behavior,
        promise,
        Some(relative_displacement),
    );
}

/// Invokes scroll() on `window` with `x` and `y` as arguments, as for the displacement of a scrollBy() call where
/// `relative_displacement` says so, and resolves `promise`, a promise or null, with the promise that returns.
///
/// # Safety
///
/// The window and the promise must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_window_scroll(
    window: *mut c_void,
    x: f64,
    y: f64,
    relative_displacement: Option<&FfiCssPixelPoint>,
    promise: *mut c_void,
) {
    // SAFETY: Guaranteed by the caller.
    let promise = (!promise.is_null()).then(|| StoredPromise::from(unsafe { promise_from_abi(promise) }));
    scroll(
        window,
        Some(x),
        Some(y),
        ScrollBehavior::Auto,
        promise,
        relative_displacement.map(|displacement| (*displacement).into()),
    );
}
