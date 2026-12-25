/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The commands of WebDriver that interact with an element, https://w3c.github.io/webdriver/#element-interaction

use core::ffi::c_void;

use ak::{Span, Utf16FlyString, Utf16String};
use libjs_rust::api::{MarkedVec, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::html::mouse_selection::elements_from_point;
use libweb_rust::html::scroll_into_view::{ScrollIntoViewAlignment, ScrollIntoViewMode};
use libweb_rust::webdriver::{
    self, container_for_element, is_element_keyboard_interactable, is_element_mutable, is_element_mutable_form_control,
    run_the_focusing_steps, run_the_unfocusing_steps,
};

use crate::bindings::dom_node::DomNode;
use crate::bindings::event_target::{CppEventTarget, current_high_resolution_time_of_node_document};
use crate::bindings::interface::allocate;
use crate::bindings::promise::{TaskSource, queue_a_task};
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::dom::document_or_shadow_root::active_element_of;
use crate::dom::element::set_inner_html_to_compliant_input;
use crate::dom::event::{AnyEvent, Event, EventInit};
use crate::html::html_insertion::fragment_serializing_algorithm_steps;
use crate::html::navigable_scrolling::ScrollBehavior;
use crate::html::navigable_scrolling::scroll_into_view::scroll_element_into_view;
use crate::infra::json::utf16_string_of_utf8;
use crate::ui_events::platform_event::create_mouse_event;
use crate::webdriver::action_dispatch::in_view_center_point;
use crate::webdriver::bidi::is_a;
use crate::webdriver::commands::{Command, CommandResult};
use crate::webdriver::input_commands::{click_an_element_with_a_pointer, type_text};
use crate::webdriver::json::{ErrorCode, Json, WebDriverError};
use crate::webdriver::properties::invalid_argument;

unsafe extern "C" {
    /// Runs the steps that read the files, whose paths are the lines of the text, select them for the input element, and
    /// complete the command.
    fn web_webdriver_select_files(select_files: *mut c_void, input: &NodeCell, paths: Span<'_, u8>);
}

/// https://w3c.github.io/webdriver/#dfn-scrolls-into-view
fn scroll_into_view(element: DomNode) {
    // 1. Let options be the following ScrollIntoViewOptions:
    // "behavior"
    //     "instant"
    // Logical scroll position "block"
    //     "end"
    // Logical scroll position "inline"
    //     "nearest"
    // 2. Run Function.[[Call]](scrollIntoView, options) with element as the this value.
    scroll_element_into_view(
        element.cell(),
        ScrollBehavior::Instant,
        ScrollIntoViewAlignment::End,
        ScrollIntoViewAlignment::Nearest,
        false,
        None,
        ScrollIntoViewMode::Always,
    );
}

/// https://w3c.github.io/webdriver/#dfn-pointer-interactable-paint-tree
fn pointer_interactable_paint_tree<'vm>(
    vm: &'vm Vm,
    document: &CppDocument,
    element: DomNode,
) -> MarkedVec<'vm, DomNode> {
    let cx = on_main_thread(vm);
    let elements = MarkedVec::new(vm);

    // 1. If element is not in the same tree as session's current browsing context's active document, return an empty
    //    sequence.
    if !dom_bindings::contains(cx, document.cell(), Some(element.cell())) {
        return elements;
    }

    // 2. Let rectangles be the DOMRect sequence returned by calling getClientRects().
    // 3. If rectangles has the length of 0, return an empty sequence.
    // 4. Let center point be the in-view center point of the first indexed element in rectangles.
    let Ok(center_point) = in_view_center_point(vm, element) else {
        return elements;
    };

    // 5. Return the elements from point given the coordinates center point.
    let (x, y) = (center_point.x.to_double(), center_point.y.to_double());
    elements_from_point(cx, document.cell(), x, y, |element| {
        elements.push(DomNode::from(element));
    });
    elements
}

/// Dispatches the event, which is trusted and may activate the document, as the events of user input are.
fn dispatch(target: DomNode, event: impl Into<AnyEvent>) {
    // SAFETY: The node is a live EventTarget.
    let target = unsafe { CppEventTarget::from_raw(core::ptr::from_ref(target.cell()).cast_mut().cast()) };
    target.dispatch_event(event);
}

/// Fires an event of the type at the target, using Event.
fn fire_an_event(vm: &Vm, target: DomNode, event_type: &str) {
    let time_stamp = current_high_resolution_time_of_node_document(target.cell());
    let event_type = Utf16FlyString::from_utf8(event_type);
    let init = EventInit::default();
    dispatch(
        target,
        allocate(vm, |_| {
            Event::new_of_kind::<Event>(EventKind::Other, event_type, &init, time_stamp)
        }),
    );
}

/// Fires an event of the type at the target, using MouseEvent.
fn fire_a_mouse_event(vm: &Vm, target: DomNode, event_type: &str) {
    let time_stamp = current_high_resolution_time_of_node_document(target.cell());
    dispatch(
        target,
        create_mouse_event(vm, &Utf16FlyString::from_utf8(event_type), time_stamp),
    );
}

/// Steps 4 to 13 of https://w3c.github.io/webdriver/#dfn-element-click
pub(super) fn click_an_element(
    vm: &Vm,
    command: &Command,
    document: &CppDocument,
    element: DomNode,
) -> Result<(), WebDriverError> {
    let cx = on_main_thread(vm);

    // 4. If the element is an input element in the file upload state return error with error code invalid argument.
    if webdriver::is_file_input(cx, element.cell()) {
        let message = "Clicking on an input element in the file upload state is not supported";
        return Err(invalid_argument(message));
    }

    // 5. Scroll into view the element’s container.
    // NB: An option element outside any select and datalist element has no container, which cannot be brought into view.
    let not_in_view = || {
        let message = "Could not bring element into view";
        WebDriverError::new(ErrorCode::ElementNotInteractable, message)
    };
    let container = container_for_element(cx, element.cell()).map(DomNode::from);
    let container = container.ok_or_else(not_in_view)?;
    scroll_into_view(container);

    let paint_tree = pointer_interactable_paint_tree(vm, document, container);

    // 6. If element’s container is still not in view, return error with error code element not interactable.
    // https://w3c.github.io/webdriver/#dfn-in-view
    // An element is in view if it is a member of its own pointer-interactable paint tree, given the pretense that its
    // pointer events are not disabled.
    if !webdriver::is_visible_for_hit_testing(cx, container.cell()) || !paint_tree.values().contains(&container) {
        return Err(not_in_view());
    }

    // 7. If element’s container is obscured by another element, return error with error code element click intercepted.
    // https://w3c.github.io/webdriver/#dfn-obscuring
    // An element is obscured if the pointer-interactable paint tree at its center point is empty, or the first element
    // in this tree is not an inclusive descendant of itself.
    let is_obscured = paint_tree.get(0).is_none_or(|first| {
        !dom_bindings::is_shadow_including_inclusive_ancestor_of(cx, container.cell(), first.cell())
    });
    if is_obscured {
        let message = "Element is obscured by another element";
        return Err(WebDriverError::new(ErrorCode::ElementClickIntercepted, message));
    }

    // 8. Matching on element:
    // -> Otherwise
    if !is_a(element, NodeClassId::HTMLOptionElement) {
        click_an_element_with_a_pointer(vm, command.clone(), element);
        return Ok(());
    }

    // -> option element
    // 1. Let parent node be the element’s container.
    let parent_node = container;

    // 2. Fire a mouseOver event at parent node.
    fire_a_mouse_event(vm, parent_node, "mouseover");

    // 3. Fire a mouseMove event at parent node.
    fire_a_mouse_event(vm, parent_node, "mousemove");

    // 4. Fire a mouseDown event at parent node.
    fire_a_mouse_event(vm, parent_node, "mousedown");

    // 5. Run the focusing steps on parent node.
    run_the_focusing_steps(cx, parent_node.cell());

    // 6. If element is not disabled:
    if !webdriver::is_actually_disabled(cx, element.cell()) {
        // 1. Fire an input event at parent node.
        fire_an_event(vm, parent_node, "input");

        // 2. Let previous selectedness be equal to element selectedness.
        // 3. If element’s container has the multiple attribute, toggle the element’s selectedness state by setting it
        //    to the opposite value of its current selectedness.
        //    Otherwise, set the element’s selectedness state to true.
        let multiple = dom_bindings::has_attribute(cx, parent_node.cell(), &Utf16String::from_utf8("multiple"));
        let previous_selectedness = webdriver::select_option(cx, element.cell(), multiple);

        // 4. If previous selectedness is false, fire a change event at parent node.
        if !previous_selectedness {
            fire_an_event(vm, parent_node, "change");
        }
    }

    // 7. Fire a mouseUp event at parent node.
    fire_a_mouse_event(vm, parent_node, "mouseup");

    // 8. Fire a click event at parent node.
    fire_a_mouse_event(vm, parent_node, "click");

    // 9. Wait until the user agent event loop has spun enough times to process the DOM events generated by the previous
    //    step.
    // NB: The completion steps wait for navigation to complete.
    queue_a_task(vm, TaskSource::Unspecified, command.clone(), |_, command| {
        command.complete(Ok(Json::Null));
    });
    Ok(())
}

/// Steps 4 to 12 of https://w3c.github.io/webdriver/#dfn-element-clear
pub(super) fn clear_an_element(vm: &Vm, document: &CppDocument, element: DomNode) -> Result<(), WebDriverError> {
    let cx = on_main_thread(vm);

    // 4. If element is not editable, return an error with error code invalid element state.
    // https://w3c.github.io/webdriver/#dfn-editable
    // Editable elements are those that can be used for typing and clearing, and they fall into two subcategories:
    // "Mutable form control elements" and "Mutable elements".
    let not_editable = || WebDriverError::new(ErrorCode::InvalidElementState, "Element is not editable");
    if !is_element_mutable_form_control(cx, element.cell()) && !is_element_mutable(cx, element.cell()) {
        return Err(not_editable());
    }

    // 5. Scroll into view the element.
    scroll_into_view(element);

    // FIXME: 6. Let timeout be session's session timeouts' implicit wait timeout.
    // FIXME: 7. Let timer be a new timer.
    // FIXME: 8. If timeout is not null:
    // FIXME:    1. Start the timer with timer and timeout.
    // FIXME: 9. Wait for element to become interactable, or timer's timeout fired flag to be set, whichever occurs first.

    // 10. If element is not interactable, return error with error code element not interactable.
    // https://w3c.github.io/webdriver/#dfn-interactable
    // An interactable element is an element which is either pointer-interactable or keyboard-interactable.
    let is_pointer_interactable = || {
        in_view_center_point(vm, element).is_ok_and(|center_point| {
            webdriver::is_element_pointer_interactable(cx, document.cell(), element.cell(), center_point)
        })
    };
    if !is_element_keyboard_interactable(cx, element.cell()) && !is_pointer_interactable() {
        let message = "Element is not interactable";
        return Err(WebDriverError::new(ErrorCode::ElementNotInteractable, message));
    }

    // 11. Run the substeps of the first matching statement:
    // -> element is a mutable form control element
    if is_element_mutable_form_control(cx, element.cell()) {
        // Invoke the steps to clear a resettable element.
        webdriver::clear_a_resettable_element(cx, element.cell());
    }
    // -> element is a mutable element
    else if is_element_mutable(cx, element.cell()) {
        // Invoke the steps to clear a content editable element.
        clear_a_content_editable_element(vm, element);
    }
    // -> otherwise
    else {
        // Return error with error code invalid element state.
        return Err(not_editable());
    }

    // 12. Return success with data null.
    Ok(())
}

/// https://w3c.github.io/webdriver/#dfn-clear-a-content-editable-element
fn clear_a_content_editable_element(vm: &Vm, element: DomNode) {
    let cx = on_main_thread(vm);

    // 1. If element's innerHTML IDL attribute is an empty string do nothing and return.
    if fragment_serializing_algorithm_steps(&element, cx, true, false).is_ok_and(|html| html.is_empty()) {
        return;
    }

    // 2. Run the focusing steps for element.
    run_the_focusing_steps(cx, element.cell());

    // 3. Set element's innerHTML IDL attribute to an empty string.
    let _ = set_inner_html_to_compliant_input(&element, cx, &Utf16String::default(), None);

    // 4. Run the unfocusing steps for the element.
    run_the_unfocusing_steps(cx, element.cell());
}

/// Steps 6 to 15 of https://w3c.github.io/webdriver/#dfn-element-send-keys
pub(super) fn send_keys_to_an_element(
    vm: &Vm,
    command: &Command,
    element: DomNode,
    text: &[u8],
    strict_file_interactability: bool,
) -> CommandResult {
    let cx = on_main_thread(vm);
    let not_interactable = |message| WebDriverError::new(ErrorCode::ElementNotInteractable, message);

    // 6. Let file be true if element is input element in the file upload state, or false otherwise.
    let file = webdriver::is_file_input(cx, element.cell());

    // NB: Step 8 asks whether the element had focus before this step focused it.
    let had_focus = webdriver::has_focus(cx, element.cell());

    // 7. If file is false or the session's strict file interactability, is true run the following substeps:
    if !file || strict_file_interactability {
        // 1. Scroll into view the element.
        scroll_into_view(element);

        // FIXME: 2. Let timeout be session's session timeouts' implicit wait timeout.
        // FIXME: 3. Let timer be a new timer.
        // FIXME: 4. If timeout is not null:
        // FIXME:    1. Start the timer with timer and timeout.
        // FIXME: 5. Wait for element to become keyboard-interactable, or timer's timeout fired flag to be set, whichever
        //           occurs first.

        // 6. If element is not keyboard-interactable, return error with error code element not interactable.
        if !is_element_keyboard_interactable(cx, element.cell()) {
            return Err(not_interactable("Element is not keyboard-interactable"));
        }

        // 7. If element is not the active element run the focusing steps for the element.
        let document = DomNode::from(dom_bindings::node_document(cx, element.cell()));
        if !active_element_of(&document).is_some_and(|active_element| active_element == element) {
            run_the_focusing_steps(cx, element.cell());
        }
    }

    // 8. Run the substeps of the first matching condition:
    // -> file is true
    if file {
        // 1. Let files be the result of splitting text on the newline (\n) character.
        let files = text
            .split(|byte| *byte == b'\n')
            .filter(|file| !file.is_empty())
            .count();

        // 2. If files is of 0 length, return an error with error code invalid argument.
        if files == 0 {
            return Err(invalid_argument("File list is empty"));
        }

        // 3. Let multiple equal the result of calling hasAttribute() with "multiple" on element.
        let multiple = dom_bindings::has_attribute(cx, element.cell(), &Utf16String::from_utf8("multiple"));

        // 4. if multiple is false and the length of files is not equal to 1, return an error with error code invalid
        //    argument.
        if !multiple && files != 1 {
            return Err(invalid_argument("Element does not accept multiple files"));
        }

        // 5. Verify that each file given by the user exists. If any do not, return error with error code invalid
        //    argument.
        // 6. Complete implementation specific steps equivalent to setting the selected files on the input element. If
        //    multiple is true files are be appended to element's selected files.
        // 7. Fire these events in order on element:
        //     1. input
        //     2. change
        // 8. Return success with data null.
        // SAFETY: The steps and the element are live.
        unsafe { web_webdriver_select_files(command.select_files.as_ptr(), element.cell(), Span::new(text)) };
        return Ok(None);
    }

    // -> element is a non-typeable form control
    if webdriver::is_element_non_typeable_form_control(cx, element.cell()) {
        // 1. If element does not have an own property named value return an error with error code element not
        //    interactable
        // NB: A non-typeable form control is an input element, which has one.

        // 2. If element is not mutable return an error with error code element not interactable.
        if !webdriver::is_input_mutable(cx, element.cell()) {
            return Err(not_interactable("Element is immutable"));
        }

        // 3. Set a property value to text on element.
        let set = dom_bindings::input_set_value(cx, element.cell(), utf16_string_of_utf8(Span::new(text)));
        assert!(set.is_ok(), "only setting the value of a file input throws");

        // FIXME: 4. If element is suffering from bad input return an error with error code invalid argument.

        // 5. Return success with data null.
        return Ok(Some(Json::Null));
    }

    // -> element is content editable
    // -> otherwise
    if !had_focus {
        webdriver::set_the_text_insertion_caret(cx, element.cell());
    }

    // 9. Let input state be the result of get the input state with session and session's current top-level browsing
    //    context.
    // 10. Let input id be a the result of generating a UUID.
    // 11. Let source be the result of create an input source with input state, and "key".
    // 12. Add an input source with input state, input id and source.
    // 13. Dispatch actions for a string with arguments input state, input id, and source, text, and session's current
    //     browsing context.
    // 14. Remove an input source with input state and input id.
    // 15. Return success with data null.
    type_text(vm, command.clone(), text);
    Ok(None)
}
