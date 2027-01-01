/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Dispatching the actions of WebDriver, https://w3c.github.io/webdriver/#dispatching-actions

use core::cell::{Cell, RefCell};
use core::f64::consts::PI;
use core::ffi::c_void;
use std::borrow::Cow;
use std::rc::Rc;

use ak::math::{atan, atan2, cos, sin, tan};
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels, FfiCssPixelPoint};
use libcompositing_rust::scrolling::{
    KeyCode, MouseEventType, ScrollGesturePhase, WheelDeltaPrecision, wheel_tick_120ths_from_pixel_delta,
};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::crypto::crypto::generate_random_uuid;
use libweb_rust::dom::cssom_view::{
    element_border_offset, element_bounding_client_rect, element_client_rects, navigable_container_of,
};
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::html::key_input::TextEditingCommand;
use libweb_rust::paint_timing::viewport_size;

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{
    TaskSource, WaitingSteps, pending_steps, queue_a_task, run_pending_steps, wait_for_all,
};
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_of};
use crate::html::navigable::CppBrowsingContext;
use crate::html::navigable_scrolling::wait_for_wheel_scrolls;
use crate::internals::internals::LockedPointerMovement;
use crate::page::pointers::mouse_has_yet_to_hover_after_removal;
use crate::page::state::PageStateRef;
use crate::platform::timer::CppTimer;
use crate::ui_events::platform_event::{
    KEY_MODIFIER_ALT, KEY_MODIFIER_CTRL, KEY_MODIFIER_SHIFT, KEY_MODIFIER_SUPER, PointerProperties, PointerType,
    button_code,
};
use crate::webdriver::action_objects::{
    Action, ActionObject, ActionsOptions, Origin, PointerFields, PointerMoveFields, PointerUpDownFields, ScrollFields,
};
use crate::webdriver::bidi::{deserialize_shared_reference, is_a};
use crate::webdriver::element_references::get_a_known_element;
use crate::webdriver::input_commands::{Afterwards, Completion};
use crate::webdriver::input_state::{GlobalKeyState, InputSource, InputState, KeyInputSource, PointerInputSource};
use crate::webdriver::json::{ErrorCode, WebDriverError};

/// UIEvents::KeyModifier::Mod_Keypad.
const KEY_MODIFIER_KEYPAD: u32 = 1 << 4;

/// How often the ticks that are over look for the hover that follows the removal of the node under the mouse, and the
/// milliseconds between two looks. A page that renders no frame does not hover, so this ends.
const MAX_HOVER_CHECKS: u32 = 60;
const HOVER_CHECK_INTERVAL: u64 = 16;

/// The input of a pointer or a wheel, laid out as WebDriver::PointerInput in Libraries/LibWeb/WebDriver/Actions.h.
#[repr(C)]
pub(crate) struct PointerInput<'a> {
    pub(crate) position: FfiCssPixelPoint,
    pub(crate) wheel_delta_x: f64,
    pub(crate) wheel_delta_y: f64,
    pub(crate) wheel_tick_120ths_x: f64,
    pub(crate) wheel_tick_120ths_y: f64,
    pub(crate) properties: PointerProperties,
    pub(crate) locked_pointer_movement: Option<&'a LockedPointerMovement>,
    /// UIEvents::KeyModifier flags.
    pub(crate) modifiers: u32,
    pub(crate) click_count: i32,
    /// UIEvents::MouseButton flags.
    pub(crate) button: u8,
    pub(crate) buttons: u8,
    pub(crate) event_type: MouseEventType,
    pub(crate) wheel_delta_precision: WheelDeltaPrecision,
    pub(crate) scroll_gesture_phase: ScrollGesturePhase,
    /// Whether the position is one in the viewport of the document, rather than in that of the local root.
    pub(crate) is_in_viewport_of_document: bool,
}

impl PointerInput<'_> {
    pub(crate) fn new(event_type: MouseEventType, position: CssPixelPoint, modifiers: u32) -> Self {
        Self {
            position: position.into(),
            wheel_delta_x: 0.0,
            wheel_delta_y: 0.0,
            wheel_tick_120ths_x: 0.0,
            wheel_tick_120ths_y: 0.0,
            properties: PointerProperties::OF_MOUSE,
            locked_pointer_movement: None,
            modifiers,
            click_count: 0,
            button: 0,
            buttons: 0,
            event_type,
            wheel_delta_precision: WheelDeltaPrecision::Discrete,
            scroll_gesture_phase: ScrollGesturePhase::None,
            is_in_viewport_of_document: false,
        }
    }

    /// The input of a wheel, whose ticks are those of the delta.
    pub(crate) fn new_wheel(
        position: CssPixelPoint,
        (delta_x, delta_y): (f64, f64),
        precision: WheelDeltaPrecision,
        modifiers: u32,
    ) -> Self {
        Self {
            wheel_delta_x: delta_x,
            wheel_delta_y: delta_y,
            wheel_tick_120ths_x: wheel_tick_120ths_from_pixel_delta(delta_x, precision),
            wheel_tick_120ths_y: wheel_tick_120ths_from_pixel_delta(delta_y, precision),
            wheel_delta_precision: precision,
            ..Self::new(MouseEventType::MouseWheel, position, modifiers)
        }
    }
}

/// The input of a key, laid out as WebDriver::KeyInput in Libraries/LibWeb/WebDriver/Actions.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct KeyInput<'a> {
    /// The command that the platform's key bindings give the key, if any.
    pub(crate) editing_command: Option<&'a TextEditingCommand>,
    /// UIEvents::KeyModifier flags.
    pub(crate) modifiers: u32,
    pub(crate) code_point: u32,
    pub(crate) key: KeyCode,
    pub(crate) physical_key: KeyCode,
    pub(crate) unmodified_key: KeyCode,
    pub(crate) is_down: bool,
    pub(crate) repeat: bool,
    pub(crate) should_insert_text: bool,
    /// Whether the platform's key bindings have the key, with or without a command.
    pub(crate) has_editing_binding: bool,
}

impl KeyInput<'_> {
    /// The press of a key that inserts no text.
    pub(crate) fn press(key: KeyCode, modifiers: u32, code_point: u32) -> Self {
        Self {
            editing_command: None,
            modifiers,
            code_point,
            key,
            physical_key: KeyCode::Key_Invalid,
            unmodified_key: KeyCode::Key_Invalid,
            is_down: true,
            repeat: false,
            should_insert_text: false,
            has_editing_binding: false,
        }
    }

    /// The release of the key that this presses.
    pub(crate) fn release(self) -> Self {
        Self {
            editing_command: None,
            is_down: false,
            repeat: false,
            should_insert_text: false,
            has_editing_binding: false,
            ..self
        }
    }
}

unsafe extern "C" {
    /// Sends the input through the UI process to the local root of the navigable of the document, and runs the steps
    /// with the cell once it was handled, maybe before this returns.
    pub(crate) fn web_webdriver_send_pointer_input(
        document: *mut c_void,
        input: &PointerInput<'_>,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
    /// Sends the input to the focused navigable of the page of the document.
    pub(crate) fn web_webdriver_send_key_input(document: *mut c_void, input: &KeyInput<'_>);
}

/// What dispatching an action sends to the page.
enum Input {
    Pointer(PointerInput<'static>),
    Key(KeyInput<'static>),
}

pub(super) fn window_not_found() -> WebDriverError {
    WebDriverError::new(ErrorCode::NoSuchWindow, "Window not found")
}

/// https://pr-preview.s3.amazonaws.com/w3c/webdriver/pull/1847.html#dfn-get-parent-offset, of the browsing context whose
/// active document is `document`, and the active document of the local root of its navigable.
// NB: Coordinates are relative to the local root of the browsing context's navigable, which is the top-level traversable
//     unless another process hosts an ancestor of the navigable.
fn get_parent_offset(vm: &Vm, document: CppDocument) -> (CssPixelPoint, CppDocument) {
    let cx = on_main_thread(vm);

    // 1. Let offsetLeft equal to 0 and offsetTop equal to 0.
    // 2. Let navigable be context's active document's parent.
    // 3. Let parent navigable be navigable's parent.
    // 4. If parent navigable is not null:
    // 5. Let containerElement be an element which navigable container presents parent navigable.
    // AD-HOC: The draft names parent navigable's container. It is navigable's, in parent navigable's document;
    //         WPT webdriver/tests/classic/perform_actions/pointer_mouse.py::test_move_to_origin_position_within_frame pins it.
    // NB: Input is dispatched to the local root, so the offset of a frame another process hosts the parent of is none.
    let Some(container_element) = navigable_container_of(cx, document.cell()) else {
        return (CssPixelPoint::default(), document);
    };
    // SAFETY: The container is live, and stays so as nothing here runs script.
    let container_element = unsafe { container_element.as_ref() };

    // 1. Let parent context be parent navigable's document's browsing context.
    // 2. Let (parentOffsetLeft, parentOffsetTop) be result of get parent offset of parent context.
    // 3. Add parentOffsetLeft to offsetLeft.
    // 4. Add parentOffsetTop to offsetTop.
    let (offset, local_root_document) = get_parent_offset(vm, document_of(vm, container_element));

    // 6. Let containerRect be the result of calling getBoundingClientRect() of containerElement.
    let container_rect = element_bounding_client_rect(cx, container_element);

    // 7. Let borderLeftWidth be the computed border-left-width of containerElement in CSS pixels.
    // 8. Let borderTopWidth be the computed border-top-width of containerElement in CSS pixels.
    let border = element_border_offset(cx, container_element);

    // 9. Add containerRect.left + borderLeftWidth to offsetLeft.
    // 10. Add containerRect.top + borderTopWidth to offsetTop.
    let offset = offset.translated(container_rect.left() + border.x, container_rect.top() + border.y);

    // 5. Return (offsetLeft, offsetTop).
    (offset, local_root_document)
}

/// https://w3c.github.io/webdriver/#dfn-center-point
pub(super) fn in_view_center_point(vm: &Vm, element: DomNode) -> Result<CssPixelPoint, WebDriverError> {
    let cx = on_main_thread(vm);
    let document = document_of(vm, element.cell());
    let (viewport_width, viewport_height) = viewport_size(cx, document.cell()).unwrap_or_default();

    // 1. Let rectangle be the first element of the DOMRect sequence returned by calling getClientRects() on element.
    let rectangles = element_client_rects(cx, element.cell());
    let Some(rectangle) = rectangles.first() else {
        let message = "Element has no client rects";
        return Err(WebDriverError::new(ErrorCode::ElementNotInteractable, message));
    };

    // 2. Let left be max(0, min(x coordinate, x coordinate + width dimension)).
    let left = CssPixels::default().max(rectangle.x.min(rectangle.x + rectangle.width));

    // 3. Let right be min(innerWidth, max(x coordinate, x coordinate + width dimension)).
    let right = viewport_width.min(rectangle.x.max(rectangle.x + rectangle.width));

    // 4. Let top be max(0, min(y coordinate, y coordinate + height dimension)).
    let top = CssPixels::default().max(rectangle.y.min(rectangle.y + rectangle.height));

    // 5. Let bottom be min(innerHeight, max(y coordinate, y coordinate + height dimension)).
    let bottom = viewport_height.min(rectangle.y.max(rectangle.y + rectangle.height));

    // 6. Let x be floor((left + right) ÷ 2.0).
    let x = ((left + right).to_double() / 2.0).floor();

    // 7. Let y be floor((top + bottom) ÷ 2.0).
    let y = ((top + bottom).to_double() / 2.0).floor();

    // 8. Return the pair of (x, y).
    Ok(CssPixelPoint::new(
        CssPixels::nearest_value_for(x),
        CssPixels::nearest_value_for(y),
    ))
}

/// The get element origin steps of the actions options.
fn get_element_origin(
    vm: &Vm,
    actions_options: ActionsOptions,
    browsing_context: &CppBrowsingContext,
    document: &CppDocument,
    reference: &[u8],
) -> Result<DomNode, WebDriverError> {
    match actions_options {
        ActionsOptions::WebElementOrigins => get_a_known_element(vm, browsing_context, reference),
        // https://w3c.github.io/webdriver-bidi/#get-element-from-inputelementorigin-steps
        ActionsOptions::InputElementOrigins => {
            // 1. Assert: origin matches input.ElementOrigin.
            // 2. Let document be navigable's active document.
            // 3. Let reference be origin["element"]
            // 4. Let environment settings be the environment settings object whose relevant global object's associated
            //    Document is document.
            // 5. Let realm be environment settings' realm execution context's Realm component.
            // 6. Let element be the result of trying to deserialize remote reference with reference, realm, and session.
            let element = deserialize_shared_reference(vm, &document.relevant_settings_object(), reference)?;

            // 7. If element doesn't implement Element return error with error code no such element.
            if !is_a(element, NodeClassId::Element) {
                let message = "The origin is not an element";
                return Err(WebDriverError::new(ErrorCode::NoSuchElement, message));
            }

            // 8. Return success with data element.
            Ok(element)
        }
    }
}

/// The coordinates in the local root that the offset from the origin is at, within its viewport.
/// https://w3c.github.io/webdriver/#dfn-get-coordinates-relative-to-an-origin, and the steps of the actions that check
/// the coordinates that it returns.
fn get_coordinates_relative_to_an_origin(
    vm: &Vm,
    executor: &ActionExecutor,
    source: Option<&PointerInputSource>,
    offset: CssPixelPoint,
    origin: &Origin,
) -> Result<CssPixelPoint, WebDriverError> {
    let document = executor
        .browsing_context
        .active_document()
        .ok_or_else(window_not_found)?;

    // FIXME: Spec-issue: If the browsing context is that of a subframe, we need to get its offset relative to the top
    //        frame, rather than its own frame.
    //        https://github.com/w3c/webdriver/issues/1840
    // 1. Let (parentOffsetLeft, parentOffsetTop) be the result of get parent offset of browsing context.
    let (parent_offset, local_root_document) = get_parent_offset(vm, document.clone());

    // 2. Run the substeps of the first matching value of origin
    let start = match origin {
        // "viewport"
        //     1. Let x equal x offset and y equal y offset.
        Origin::Viewport => CssPixelPoint::default(),

        // "pointer"
        //     1. Let start x be equal to the x property of source.
        //     2. Let start y be equal to the y property of source.
        //     3. Let x equal start x + x offset and y equal start y + y offset.
        Origin::Pointer => source.expect("scroll actions reject a pointer origin").position,

        // Otherwise
        //     1. Let element be the result of trying to run actions options' get element origin steps with origin and
        //        browsing context.
        //     2. If element is null, return error with error code no such element.
        //     3. Let x element and y element be the result of calculating the in-view center point of element.
        //     4. Let x equal x element + x offset, and y equal y element + y offset.
        Origin::Element(reference) => {
            let element = get_element_origin(
                vm,
                executor.actions_options,
                &executor.browsing_context,
                &document,
                reference,
            )?;
            in_view_center_point(vm, element)?
        }
    };

    // 2. Return (x + parentOffsetLeft, y + parentOffsetTop)
    let coordinates = start
        .translated(offset.x, offset.y)
        .translated(parent_offset.x, parent_offset.y);

    // 5. If x is less than 0 or greater than the width of the viewport in CSS pixels, then return error with error code
    //    move target out of bounds.
    // 6. If y is less than 0 or greater than the height of the viewport in CSS pixels, then return error with error
    //    code move target out of bounds.
    let (width, height) = viewport_size(on_main_thread(vm), local_root_document.cell()).unwrap_or_default();
    let zero = CssPixels::default();
    if coordinates.x < zero || coordinates.x > width || coordinates.y < zero || coordinates.y > height {
        let (x, y) = (coordinates.x.to_double(), coordinates.y.to_double());
        return Err(WebDriverError::new(
            ErrorCode::MoveTargetOutOfBounds,
            format!("Coordinates [{x},{y}] are out of bounds"),
        ));
    }
    Ok(coordinates)
}

/// https://w3c.github.io/webdriver/#dfn-computing-the-tick-duration
fn compute_the_tick_duration(tick_actions: &[ActionObject]) -> u64 {
    // 1. Let max duration be 0.
    // 2. For each action object in tick actions:
    // 1. let duration be undefined.
    // 2. If action object has subtype property set to "pause" or action object has type property set to "pointer" and
    //    subtype property set to "pointerMove", or action object has type property set to "wheel" and subtype property
    //    set to "scroll", let duration be equal to the duration property of action object.
    // 3. If duration is not undefined, and duration is greater than max duration, let max duration be equal to
    //    duration.
    // 3. Return max duration.
    tick_actions
        .iter()
        .filter_map(|action_object| match &action_object.action {
            Action::Pause { duration }
            | Action::PointerMove(PointerMoveFields { duration, .. })
            | Action::Scroll(ScrollFields { duration, .. }) => *duration,
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// https://w3c.github.io/webdriver/#dfn-normalized-key-value
fn normalized_key_value(key: u32) -> Cow<'static, str> {
    // The normalized key value for a raw key key is, if key appears in the table below, the string value in the second
    // column on the row containing key's unicode code point in the first column, otherwise it is key.
    Cow::Borrowed(match key {
        0xE000 => "Unidentified",
        0xE001 => "Cancel",
        0xE002 => "Help",
        0xE003 => "Backspace",
        0xE004 => "Tab",
        0xE005 => "Clear",
        0xE006 => "Return",
        0xE007 => "Enter",
        0xE008 => "Shift",
        0xE009 => "Control",
        0xE00A => "Alt",
        0xE00B => "Pause",
        0xE00C => "Escape",
        0xE00D => " ",
        0xE00E => "PageUp",
        0xE00F => "PageDown",
        0xE010 => "End",
        0xE011 => "Home",
        0xE012 => "ArrowLeft",
        0xE013 => "ArrowUp",
        0xE014 => "ArrowRight",
        0xE015 => "ArrowDown",
        0xE016 => "Insert",
        0xE017 => "Delete",
        0xE018 => ";",
        0xE019 => "=",
        0xE01A => "0",
        0xE01B => "1",
        0xE01C => "2",
        0xE01D => "3",
        0xE01E => "4",
        0xE01F => "5",
        0xE020 => "6",
        0xE021 => "7",
        0xE022 => "8",
        0xE023 => "9",
        0xE024 => "*",
        0xE025 => "+",
        0xE026 => ",",
        0xE027 => "-",
        0xE028 => ".",
        0xE029 => "/",
        0xE031 => "F1",
        0xE032 => "F2",
        0xE033 => "F3",
        0xE034 => "F4",
        0xE035 => "F5",
        0xE036 => "F6",
        0xE037 => "F7",
        0xE038 => "F8",
        0xE039 => "F9",
        0xE03A => "F10",
        0xE03B => "F11",
        0xE03C => "F12",
        0xE03D => "Meta",
        0xE040 => "ZenkakuHankaku",
        0xE050 => "Shift",
        0xE051 => "Control",
        0xE052 => "Alt",
        0xE053 => "Meta",
        0xE054 => "PageUp",
        0xE055 => "PageDown",
        0xE056 => "End",
        0xE057 => "Home",
        0xE058 => "ArrowLeft",
        0xE059 => "ArrowUp",
        0xE05A => "ArrowRight",
        0xE05B => "ArrowDown",
        0xE05C => "Insert",
        0xE05D => "Delete",
        _ => {
            let key = char::from_u32(key).unwrap_or(char::REPLACEMENT_CHARACTER);
            return Cow::Owned(key.into());
        }
    })
}

pub(crate) struct KeyCodeData {
    key: u32,
    alternate_key: Option<u32>,
    pub(crate) code: KeyCode,
    /// UIEvents::KeyModifier flags.
    pub(crate) modifiers: u32,
}

const fn key(key: char, alternate_key: char, code: KeyCode) -> KeyCodeData {
    KeyCodeData {
        key: key as u32,
        alternate_key: Some(alternate_key as u32),
        code,
        modifiers: 0,
    }
}

const fn special_key(key: u32, code: KeyCode) -> KeyCodeData {
    KeyCodeData {
        key,
        alternate_key: None,
        code,
        modifiers: 0,
    }
}

const fn keypad_key(key: u32, alternate_key: Option<u32>, code: KeyCode) -> KeyCodeData {
    KeyCodeData {
        key,
        alternate_key,
        code,
        modifiers: KEY_MODIFIER_KEYPAD,
    }
}

/// The normalised key values (0xE000-0xE05D) are defined in the keyboard actions table:
/// https://w3c.github.io/webdriver/#keyboard-actions
static KEY_CODE_DATA: &[KeyCodeData] = &[
    key('`', '~', KeyCode::Key_Backtick),
    key('\\', '|', KeyCode::Key_Backslash),
    special_key(0xE003, KeyCode::Key_Backspace),
    key('[', '{', KeyCode::Key_LeftBracket),
    key(']', '}', KeyCode::Key_RightBracket),
    key(',', '<', KeyCode::Key_Comma),
    key('0', ')', KeyCode::Key_0),
    key('1', '!', KeyCode::Key_1),
    key('2', '@', KeyCode::Key_2),
    key('3', '#', KeyCode::Key_3),
    key('4', '$', KeyCode::Key_4),
    key('5', '%', KeyCode::Key_5),
    key('6', '^', KeyCode::Key_6),
    key('7', '&', KeyCode::Key_7),
    key('8', '*', KeyCode::Key_8),
    key('9', '(', KeyCode::Key_9),
    key('=', '+', KeyCode::Key_Equal),
    // FIXME: "IntlBackslash"
    key('a', 'A', KeyCode::Key_A),
    key('b', 'B', KeyCode::Key_B),
    key('c', 'C', KeyCode::Key_C),
    key('d', 'D', KeyCode::Key_D),
    key('e', 'E', KeyCode::Key_E),
    key('f', 'F', KeyCode::Key_F),
    key('g', 'G', KeyCode::Key_G),
    key('h', 'H', KeyCode::Key_H),
    key('i', 'I', KeyCode::Key_I),
    key('j', 'J', KeyCode::Key_J),
    key('k', 'K', KeyCode::Key_K),
    key('l', 'L', KeyCode::Key_L),
    key('m', 'M', KeyCode::Key_M),
    key('n', 'N', KeyCode::Key_N),
    key('o', 'O', KeyCode::Key_O),
    key('p', 'P', KeyCode::Key_P),
    key('q', 'Q', KeyCode::Key_Q),
    key('r', 'R', KeyCode::Key_R),
    key('s', 'S', KeyCode::Key_S),
    key('t', 'T', KeyCode::Key_T),
    key('u', 'U', KeyCode::Key_U),
    key('v', 'V', KeyCode::Key_V),
    key('w', 'W', KeyCode::Key_W),
    key('x', 'X', KeyCode::Key_X),
    key('y', 'Y', KeyCode::Key_Y),
    key('z', 'Z', KeyCode::Key_Z),
    key('-', '_', KeyCode::Key_Minus),
    key('.', '>', KeyCode::Key_Period),
    key('\'', '"', KeyCode::Key_Apostrophe),
    key(';', ':', KeyCode::Key_Semicolon),
    key('/', '?', KeyCode::Key_Slash),
    special_key(' ' as u32, KeyCode::Key_Space),
    special_key(0xE00A, KeyCode::Key_LeftAlt),
    special_key(0xE052, KeyCode::Key_RightAlt),
    special_key(0xE009, KeyCode::Key_LeftControl),
    special_key(0xE051, KeyCode::Key_RightControl),
    special_key(0xE006, KeyCode::Key_Return),
    special_key(0xE00B, KeyCode::Key_PauseBreak),
    special_key(0xE03D, KeyCode::Key_LeftSuper),
    special_key(0xE053, KeyCode::Key_RightSuper),
    special_key(0xE008, KeyCode::Key_LeftShift),
    special_key(0xE050, KeyCode::Key_RightShift),
    special_key(0xE00D, KeyCode::Key_Space),
    special_key(0xE004, KeyCode::Key_Tab),
    special_key(0xE017, KeyCode::Key_Delete),
    special_key(0xE010, KeyCode::Key_End),
    // FIXME: "Help"
    special_key(0xE011, KeyCode::Key_Home),
    special_key(0xE016, KeyCode::Key_Insert),
    special_key(0xE00F, KeyCode::Key_PageDown),
    special_key(0xE00E, KeyCode::Key_PageUp),
    special_key(0xE015, KeyCode::Key_Down),
    special_key(0xE012, KeyCode::Key_Left),
    special_key(0xE014, KeyCode::Key_Right),
    special_key(0xE013, KeyCode::Key_Up),
    special_key(0xE00C, KeyCode::Key_Escape),
    special_key(0xE031, KeyCode::Key_F1),
    special_key(0xE032, KeyCode::Key_F2),
    special_key(0xE033, KeyCode::Key_F3),
    special_key(0xE034, KeyCode::Key_F4),
    special_key(0xE035, KeyCode::Key_F5),
    special_key(0xE036, KeyCode::Key_F6),
    special_key(0xE037, KeyCode::Key_F7),
    special_key(0xE038, KeyCode::Key_F8),
    special_key(0xE039, KeyCode::Key_F9),
    special_key(0xE03A, KeyCode::Key_F10),
    special_key(0xE03B, KeyCode::Key_F11),
    special_key(0xE03C, KeyCode::Key_F12),
    keypad_key(0xE019, None, KeyCode::Key_Equal),
    keypad_key(0xE01A, Some(0xE05C), KeyCode::Key_0),
    keypad_key(0xE01B, Some(0xE056), KeyCode::Key_1),
    keypad_key(0xE01C, Some(0xE05B), KeyCode::Key_2),
    keypad_key(0xE01D, Some(0xE055), KeyCode::Key_3),
    keypad_key(0xE01E, Some(0xE058), KeyCode::Key_4),
    keypad_key(0xE01F, None, KeyCode::Key_5),
    keypad_key(0xE020, Some(0xE05A), KeyCode::Key_6),
    keypad_key(0xE021, Some(0xE057), KeyCode::Key_7),
    keypad_key(0xE022, Some(0xE059), KeyCode::Key_8),
    keypad_key(0xE023, Some(0xE054), KeyCode::Key_9),
    keypad_key(0xE025, None, KeyCode::Key_Plus),
    keypad_key(0xE026, None, KeyCode::Key_Comma),
    keypad_key(0xE028, Some(0xE05D), KeyCode::Key_Period),
    keypad_key(0xE029, None, KeyCode::Key_Slash),
    keypad_key(0xE007, None, KeyCode::Key_Return),
    keypad_key(0xE024, None, KeyCode::Key_Asterisk),
    keypad_key(0xE027, None, KeyCode::Key_Minus),
];

/// https://w3c.github.io/webdriver/#dfn-code
pub(crate) fn key_code_data(code_point: u32) -> Option<&'static KeyCodeData> {
    // The code for key is the value in the last column of the following table on the row with key in either the first or
    // second column, if any such row exists, otherwise it is undefined.
    KEY_CODE_DATA
        .iter()
        .find(|data| data.key == code_point || data.alternate_key == Some(code_point))
}

/// https://w3c.github.io/webdriver/#dfn-shifted-character
pub(super) fn is_shifted_character(code_point: u32) -> bool {
    // A shifted character is one that appears in the second column of the following table.
    key_code_data(code_point).is_some_and(|data| data.alternate_key == Some(code_point))
}

/// The code point that the raw key types, or 0 if it types none.
pub(crate) fn code_point_of_key(raw_key: u32) -> u32 {
    match raw_key {
        0xE003 => 0x08,
        0xE004 => '\t'.into(),
        0xE007 => '\n'.into(),
        0xE00D => ' '.into(),
        0xE018 => ';'.into(),
        0xE019 => '='.into(),
        0xE01A..=0xE023 => u32::from('0') + (raw_key - 0xE01A),
        0xE024 => '*'.into(),
        0xE025 => '+'.into(),
        0xE026 => ','.into(),
        0xE027 => '-'.into(),
        0xE028 => '.'.into(),
        0xE029 => '/'.into(),
        0xE000..=0xE05D => 0,
        _ => raw_key,
    }
}

/// The input of the raw key, with the UIEvents::KeyModifier flags.
fn key_input(raw_key: u32, modifiers: u32, is_down: bool, repeat: bool) -> KeyInput<'static> {
    let code = key_code_data(raw_key);
    let modifiers = modifiers | code.map_or(0, |code| code.modifiers);
    let shifted_code_point = code
        .filter(|_| modifiers & KEY_MODIFIER_SHIFT != 0)
        .and_then(|code| code.alternate_key);
    let code_point = shifted_code_point.unwrap_or_else(|| code_point_of_key(raw_key));

    let inserts_text = (1..0xE000).contains(&code_point)
        && modifiers & (KEY_MODIFIER_CTRL | KEY_MODIFIER_ALT | KEY_MODIFIER_SUPER) == 0;
    let key = code.map_or(KeyCode::Key_Invalid, |code| code.code);
    KeyInput {
        is_down,
        repeat,
        should_insert_text: is_down && inserts_text,
        ..KeyInput::press(key, modifiers, code_point)
    }
}

/// Sets the item of the source for the key, if it is that of a modifier, and returns the UIEvents::KeyModifier flag of
/// that modifier, or none.
fn set_modifier_of_source(source: &mut KeyInputSource, key: &str, is_down: bool) -> u32 {
    let (item, modifier) = match key {
        "Alt" => (&mut source.alt, KEY_MODIFIER_ALT),
        "Shift" => (&mut source.shift, KEY_MODIFIER_SHIFT),
        "Control" => (&mut source.ctrl, KEY_MODIFIER_CTRL),
        "Meta" => (&mut source.meta, KEY_MODIFIER_SUPER),
        _ => return 0,
    };
    *item = is_down;
    modifier
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-a-keydown-action
fn dispatch_a_key_down_action(raw_key: u32, source: &mut KeyInputSource, global_key_state: GlobalKeyState) -> Input {
    // 1. Let raw key be equal to the action object's value property.
    // 2. Let key be equal to the normalized key value for raw key.
    let key = normalized_key_value(raw_key);

    // 3. If the source's pressed property contains key, let repeat be true, otherwise let repeat be false.
    let repeat = source.pressed.contains(&key);

    // 4. Let code be the code for raw key.
    // 5. Let location be the key location for raw key.
    // 6. Let charCode, keyCode and which be the implementation-specific values of the charCode, keyCode and which
    //    properties appropriate for a key with key key and location location on a 102 key US keyboard, following the
    //    guidelines in [UI-EVENTS].

    // 7. If key is "Alt", let source's alt property be true.
    // 8. If key is "Shift", let source's shift property be true.
    // 9. If key is "Control", let source's ctrl property be true.
    // 10. If key is "Meta", let source's meta property be true.
    let modifiers = global_key_state.modifiers() | set_modifier_of_source(source, &key, true);

    // 11. Add key to source's pressed property.
    source.pressed.insert(key);

    // 12. Perform implementation-specific action dispatch steps on browsing context equivalent to pressing a key on the
    //     keyboard in accordance with the requirements of [UI-EVENTS], and producing the following events, as
    //     appropriate, with the specified properties. This will always produce events including at least a keyDown
    //     event.
    // 13. Return success with data null.
    Input::Key(key_input(raw_key, modifiers, true, repeat))
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-a-keyup-action
fn dispatch_a_key_up_action(
    raw_key: u32,
    source: &mut KeyInputSource,
    global_key_state: GlobalKeyState,
) -> Option<Input> {
    // 1. Let raw key be equal to action object's value property.
    // 2. Let key be equal to the normalized key value for raw key.
    let key = normalized_key_value(raw_key);

    // 3. If the source's pressed item does not contain key, return.
    // 11. Remove key from sources's pressed property.
    if !source.pressed.remove(&key) {
        return None;
    }

    // 4. Let code be the code for raw key.
    // 5. Let location be the key location for raw key.
    // 6. Let charCode, keyCode and which be the implementation-specific values of the charCode, keyCode and which
    //    properties appropriate for a key with key key and location location on a 102 key US keyboard, following the
    //    guidelines in [UI-EVENTS].

    // 7. If key is "Alt", let source's alt property be false.
    // 8. If key is "Shift", let source's shift property be false.
    // 9. If key is "Control", let source's ctrl property be false.
    // 10. If key is "Meta", let source's meta property be false.
    let modifiers = global_key_state.modifiers() & !set_modifier_of_source(source, &key, false);

    // 12. Perform implementation-specific action dispatch steps on browsing context equivalent to releasing a key on
    //     the keyboard in accordance with the requirements of [UI-EVENTS], and producing at least the following events
    //     with the specified properties:
    // 13. Return success with data null.
    Some(Input::Key(key_input(raw_key, modifiers, false, false)))
}

/// The tilts that the angles stand for,
/// https://w3c.github.io/pointerevents/#converting-between-tiltx-tilty-and-altitudeangle-azimuthangle
fn tilts_of_angles(altitude: f64, azimuth: f64) -> (i32, i32) {
    let (mut tilt_x, mut tilt_y) = (0.0, 0.0);
    if altitude == 0.0 {
        if !(PI / 2.0..=3.0 * PI / 2.0).contains(&azimuth) {
            tilt_x = 90.0;
        } else if azimuth > PI / 2.0 && azimuth < 3.0 * PI / 2.0 {
            tilt_x = -90.0;
        }
        if azimuth > 0.0 && azimuth < PI {
            tilt_y = 90.0;
        } else if azimuth > PI && azimuth < 2.0 * PI {
            tilt_y = -90.0;
        }
    } else {
        tilt_x = atan(cos(azimuth) / tan(altitude)) * 180.0 / PI;
        tilt_y = atan(sin(azimuth) / tan(altitude)) * 180.0 / PI;
    }
    ((tilt_x + 0.5).floor() as i32, (tilt_y + 0.5).floor() as i32)
}

/// The altitude and the azimuth angle that the tilts stand for,
/// https://w3c.github.io/pointerevents/#converting-between-tiltx-tilty-and-altitudeangle-azimuthangle
fn angles_of_tilts(tilt_x: i32, tilt_y: i32) -> (f64, f64) {
    let (radians_x, radians_y) = (f64::from(tilt_x) * PI / 180.0, f64::from(tilt_y) * PI / 180.0);
    let is_flat = tilt_x.abs() == 90 || tilt_y.abs() == 90;
    let azimuth = match (tilt_x, tilt_y) {
        (0, 0) => 0.0,
        (0, 1..) => PI / 2.0,
        (0, _) => 3.0 * PI / 2.0,
        (_, 0) if tilt_x < 0 => PI,
        (_, 0) => 0.0,
        _ if is_flat => 0.0,
        _ => {
            let azimuth = atan2(tan(radians_y), tan(radians_x));
            if azimuth < 0.0 { azimuth + 2.0 * PI } else { azimuth }
        }
    };
    let altitude = match (tilt_x, tilt_y) {
        _ if is_flat => 0.0,
        (0, _) => PI / 2.0 - radians_y.abs(),
        (_, 0) => PI / 2.0 - radians_x.abs(),
        _ => atan(1.0 / (tan(radians_x).powi(2) + tan(radians_y).powi(2)).sqrt()),
    };
    (altitude, azimuth)
}

fn pointer_properties(action: &PointerFields, source: &PointerInputSource, is_active: bool) -> PointerProperties {
    if source.subtype == PointerType::Mouse {
        return PointerProperties::OF_MOUSE;
    }

    // NB: Platforms may supply either orientation representation. Preserve explicitly supplied components.
    let (mut tilt_x, mut tilt_y) = (action.tilt_x.unwrap_or(0), action.tilt_y.unwrap_or(0));
    let mut altitude_angle = action.altitude_angle.unwrap_or(PI / 2.0);
    let mut azimuth_angle = action.azimuth_angle.unwrap_or(0.0);
    if action.altitude_angle.is_some() || action.azimuth_angle.is_some() {
        let tilts = tilts_of_angles(altitude_angle, azimuth_angle);
        tilt_x = action.tilt_x.unwrap_or(tilts.0);
        tilt_y = action.tilt_y.unwrap_or(tilts.1);
    } else if action.tilt_x.is_some() || action.tilt_y.is_some() {
        (altitude_angle, azimuth_angle) = angles_of_tilts(tilt_x, tilt_y);
    }

    PointerProperties {
        pointer_id: source.pointer_id.cast_signed(),
        pointer_type: source.subtype,
        width: action.width.unwrap_or(1.0),
        height: action.height.unwrap_or(1.0),
        pressure: if is_active { action.pressure.unwrap_or(0.5) } else { 0.0 },
        tangential_pressure: action.tangential_pressure.unwrap_or(0.0),
        tilt_x,
        tilt_y,
        twist: action.twist.unwrap_or(0).cast_signed(),
        altitude_angle,
        azimuth_angle,
    }
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-a-pointerdown-action
fn dispatch_a_pointer_down_action(
    action_object: &PointerUpDownFields,
    source: &mut PointerInputSource,
    global_key_state: GlobalKeyState,
) -> Option<Input> {
    // 1. Let pointerType be equal to action object's pointerType property.
    // 2. Let button be equal to action object's button property.
    let button = action_object.button;

    // 3. If the source's pressed property contains button return success with data null.
    if source.pressed & button == button {
        return None;
    }

    // 6. Add button to the set corresponding to source's pressed property, and let buttons be the resulting value of
    //    that property.
    source.pressed |= button;

    // 4. Let x be equal to source's x property.
    // 5. Let y be equal to source's y property.
    // 7. Let width be equal to action object's width property.
    // 8. Let height be equal to action object's height property.
    // 9. Let pressure be equal to action object's pressure property.
    // 10. Let tangentialPressure be equal to action object's tangentialPressure property.
    // 11. Let tiltX be equal to action object's tiltX property.
    // 12. Let tiltY be equal to action object's tiltY property.
    // 13. Let twist be equal to action object's twist property.
    // 14. Let altitudeAngle be equal to action object's altitudeAngle property.
    // 15. Let azimuthAngle be equal to action object's azimuthAngle property.

    // 16. Perform implementation-specific action dispatch steps on browsing context equivalent to pressing the button
    //     numbered button on the pointer with pointerId equal to source's pointerId, having type pointerType at viewport
    //     x coordinate x, viewport y coordinate y, width, height, pressure, tangentialPressure, tiltX, tiltY, twist,
    //     altitudeAngle, azimuthAngle, with buttons buttons depressed in accordance with the requirements of [UI-EVENTS]
    //     and [POINTER-EVENTS]. set ctrlKey, shiftKey, altKey, and metaKey equal to the corresponding items in global
    //     key state. Type specific properties for the pointer that are not exposed through the webdriver API must be
    //     set to the default value specified for hardware that doesn't support that property.
    let double_click_interval = Duration::from_milliseconds(500);
    let continues_click_sequence = source.last_release_click_count > 0
        && source.last_released_button == button
        && source.last_release_position == source.position
        && MonotonicTime::now_coarse() - source.last_release_time <= double_click_interval;
    let click_count = if continues_click_sequence {
        source.last_release_click_count.saturating_add(1)
    } else {
        1
    };
    if let Ok(button_code) = usize::try_from(button_code(button)) {
        source.pressed_click_counts[button_code] = click_count;
    }

    // 17. Return success with data null.
    Some(Input::Pointer(PointerInput {
        button: button as u8,
        buttons: source.pressed as u8,
        click_count,
        properties: pointer_properties(&action_object.pointer, source, true),
        ..PointerInput::new(MouseEventType::MouseDown, source.position, global_key_state.modifiers())
    }))
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-a-pointerup-action
fn dispatch_a_pointer_up_action(
    action_object: &PointerUpDownFields,
    source: &mut PointerInputSource,
    global_key_state: GlobalKeyState,
) -> Option<Input> {
    // 1. Let pointerType be equal to action object's pointerType property.
    // 2. Let button be equal to action object's button property.
    let button = action_object.button;

    // 3. If the source's pressed property does not contain button, return success with data null.
    if source.pressed & button != button {
        return None;
    }

    // 6. Remove button from the set corresponding to source's pressed property, and let buttons be the resulting value
    //    of that property.
    source.pressed &= !button;

    // 4. Let x be equal to source's x property.
    // 5. Let y be equal to source's y property.
    // 7. Perform implementation-specific action dispatch steps on browsing context equivalent to releasing the button
    //    numbered button on the pointer with pointerId equal to input source's pointerId, having type pointerType at
    //    viewport x coordinate x, viewport y coordinate y, with buttons buttons depressed, in accordance with the
    //    requirements of [UI-EVENTS] and [POINTER-EVENTS]. The generated events must set ctrlKey, shiftKey, altKey,
    //    and metaKey equal to the corresponding items in global key state. Type specific properties for the pointer
    //    that are not exposed through the webdriver API must be set to the default value specified for hardware that
    //    doesn't support that property.
    let click_count = usize::try_from(button_code(button)).map_or(0, |code| source.pressed_click_counts[code]);
    source.last_release_click_count = click_count;
    source.last_released_button = button;
    source.last_release_position = source.position;
    source.last_release_time = MonotonicTime::now_coarse();

    // 8. Return success with data null.
    Some(Input::Pointer(PointerInput {
        button: button as u8,
        buttons: source.pressed as u8,
        click_count,
        properties: pointer_properties(&action_object.pointer, source, source.pressed != 0),
        ..PointerInput::new(MouseEventType::MouseUp, source.position, global_key_state.modifiers())
    }))
}

/// https://w3c.github.io/webdriver/#dfn-perform-a-pointer-move
fn perform_a_pointer_move(
    action_object: &PointerFields,
    source: &mut PointerInputSource,
    global_key_state: GlobalKeyState,
    coordinates: CssPixelPoint,
) -> Option<Input> {
    // FIXME: 1. Let time delta be the time since the beginning of the current tick, measured in milliseconds on a
    //           monotonic clock.
    // FIXME: 2. Let duration ratio be the ratio of time delta and duration, if duration is greater than 0, or 1
    //           otherwise.
    // FIXME: 3. If duration ratio is 1, or close enough to 1 that the implementation will not further subdivide the
    //           move action, let last be true. Otherwise let last be false.
    // FIXME: 4. If last is true, let x equal target x and y equal target y.
    // FIXME: 5. Otherwise let x equal an approximation to duration ratio × (target x - start x) + start x, and y equal
    //           an approximation to duration ratio × (target y - start y) + start y.

    // 6. Let current x equal the x property of input state.
    // 7. Let current y equal the y property of input state.
    // 8. If x is not equal to current x or y is not equal to current y, run the following steps:
    // AD-HOC: Contact geometry and pressure can change without changing the coordinates, so touch and pen moves are
    //         dispatched even when the position stays the same.
    if source.position == coordinates && source.subtype == PointerType::Mouse {
        return None;
    }

    // 1. Let buttons be equal to input state's buttons property.
    let buttons = source.pressed;

    // 3. Let input state's x property equal x and y property equal y.
    source.position = coordinates;

    // 2. Perform implementation-specific action dispatch steps on browsing context equivalent to moving the pointer
    //    with pointerId equal to input source's pointerId, having type pointerType from viewport x coordinate current
    //    x, viewport y coordinate current y to viewport x coordinate x and viewport y coordinate y, width, height,
    //    pressure, tangentialPressure, tiltX, tiltY, twist, altitudeAngle, azimuthAngle, with buttons buttons
    //    depressed, in accordance with the requirements of [UI-EVENTS] and [POINTER-EVENTS]. The generated events
    //    must set ctrlKey, shiftKey, altKey, and metaKey equal to the corresponding items in global key state. Type
    //    specific properties for the pointer that are not exposed through the WebDriver API must be set to the
    //    default value specified for hardware that doesn't support that property. In the case where the pointerType
    //    is "pen" or "touch", and buttons is empty, this may be a no-op. For a pointer of type "mouse" this will
    //    always produce events including at least a pointerMove event.
    Some(Input::Pointer(PointerInput {
        buttons: buttons as u8,
        properties: pointer_properties(action_object, source, buttons != 0),
        ..PointerInput::new(MouseEventType::MouseMove, coordinates, global_key_state.modifiers())
    }))

    // FIXME: 9. If last is true, return.
    // FIXME: 10. Run the following substeps in parallel:
    // FIXME: 1. Asynchronously wait for an implementation defined amount of time to pass.
    // FIXME: 2. Perform a pointer move with arguments input state, duration, start x, start y, target x, target y.
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-a-pointermove-action
fn dispatch_a_pointer_move_action(
    vm: &Vm,
    executor: &ActionExecutor,
    action_object: &PointerMoveFields,
    source: &mut PointerInputSource,
    global_key_state: GlobalKeyState,
) -> Result<Option<Input>, WebDriverError> {
    // 1. Let x offset be equal to the x property of action object.
    // 2. Let y offset be equal to the y property of action object.
    // 3. Let origin be equal to the origin property of action object.
    // 4. Let (x, y) be the result of trying to get coordinates relative to an origin with source, x offset, y offset,
    //    origin, browsing context, and actions options.
    // 5. If x is less than 0 or greater than the width of the viewport in CSS pixels, then return error with error code
    //    move target out of bounds.
    // 6. If y is less than 0 or greater than the height of the viewport in CSS pixels, then return error with error
    //    code move target out of bounds.
    let (offset, origin) = (action_object.position, &action_object.origin);
    let coordinates = get_coordinates_relative_to_an_origin(vm, executor, Some(source), offset, origin)?;

    // 7. Let duration be equal to action object's duration property if it is not undefined, or tick duration otherwise.
    // FIXME: 8. If duration is greater than 0 and inside any implementation-defined bounds, asynchronously wait for an
    //           implementation defined amount of time to pass.

    // 9. Let width be equal to action object's width property.
    // 10. Let height be equal to action object's height property.
    // 11. Let pressure be equal to action object's pressure property.
    // 12. Let tangentialPressure be equal to action object's tangentialPressure property.
    // 13. Let tiltX be equal to action object's tiltX property.
    // 14. Let tiltY be equal to action object's tiltY property.
    // 15. Let twist be equal to action object's twist property.
    // 16. Let altitudeAngle be equal to action object's altitudeAngle property.
    // 17. Let azimuthAngle be equal to action object's azimuthAngle property.

    // 18. Perform a pointer move with arguments source, global key state, duration, start x, start y, x, y, width,
    //     height, pressure, tangentialPressure, tiltX, tiltY, twist, altitudeAngle, azimuthAngle.
    // 19. Return success with data null.
    Ok(perform_a_pointer_move(
        &action_object.pointer,
        source,
        global_key_state,
        coordinates,
    ))
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-a-scroll-action
fn dispatch_a_scroll_action(
    vm: &Vm,
    executor: &ActionExecutor,
    action_object: &ScrollFields,
    global_key_state: GlobalKeyState,
) -> Result<Input, WebDriverError> {
    // 1. Let x offset be equal to the x property of action object.
    // 2. Let y offset be equal to the y property of action object.
    let offset = CssPixelPoint::new(
        CssPixels::from_integer(action_object.x),
        CssPixels::from_integer(action_object.y),
    );

    // 3. Let origin be equal to the origin property of action object.
    // 4. Let (x, y) be the result of trying to get coordinates relative to an origin with source, x offset, y offset,
    //    origin, browsing context, and actions options.
    // 5. If x is less than 0 or greater than the width of the viewport in CSS pixels, then return error with error
    //    code move target out of bounds.
    // 6. If y is less than 0 or greater than the height of the viewport in CSS pixels, then return error with error
    //    code move target out of bounds.
    let coordinates = get_coordinates_relative_to_an_origin(vm, executor, None, offset, &action_object.origin)?;

    // 7. Let delta x be equal to the deltaX property of action object.
    // 8. Let delta y be equal to the deltaY property of action object.
    // 9. Let duration be equal to action object's duration property if it is not undefined, or tick duration otherwise.
    // FIXME: 10. If duration is greater than 0 and inside any implementation-defined bounds, asynchronously wait for
    //            an implementation defined amount of time to pass.

    // 11. Perform implementation-specific action dispatch steps on browsing context equivalent to scrolling by delta x
    //     and delta y at viewport x coordinate x, viewport y coordinate y. Set ctrlKey, shiftKey, altKey, and metaKey
    //     equal to the corresponding items in global key state. The scroll may be performed as a series of increments,
    //     but the total scroll applied at the end of duration milliseconds must be delta x and delta y, and after each
    //     increment the sum of the applied deltas must not be greater than delta x and delta y.
    // AD-HOC: A scroll action emulates a mouse wheel, so its deltas are stepwise wheel input. A snap container the
    //         action scrolls therefore ends at the snap position the input selects, rather than at the requested delta.
    // 12. Return success with data null.
    let delta = (action_object.delta_x as f64, action_object.delta_y as f64);
    let modifiers = global_key_state.modifiers();
    Ok(Input::Pointer(PointerInput::new_wheel(
        coordinates,
        delta,
        WheelDeltaPrecision::Discrete,
        modifiers,
    )))
}

fn dispatch_a_pointer_cancel_action(
    source: &mut PointerInputSource,
    global_key_state: GlobalKeyState,
) -> Result<Input, WebDriverError> {
    if source.subtype == PointerType::Mouse {
        let message = "Mouse cancel events not implemented";
        return Err(WebDriverError::new(ErrorCode::UnsupportedOperation, message));
    }
    source.pressed = 0;
    Ok(Input::Pointer(PointerInput {
        properties: pointer_properties(&PointerFields::of_type(source.subtype), source, false),
        ..PointerInput::new(
            MouseEventType::MouseCancel,
            source.position,
            global_key_state.modifiers(),
        )
    }))
}

/// The actions of a command as they run, tick by tick. The page keeps this alive until they have finished.
#[derive(Trace)]
pub(crate) struct ActionExecutor {
    page: PageStateRef,
    browsing_context: CppBrowsingContext,
    #[gc(untraced = "it holds no GC cells")]
    input_state: Rc<RefCell<InputState>>,
    #[gc(untraced = "it holds no GC cells")]
    actions_by_tick: Vec<Vec<ActionObject>>,
    #[gc(untraced = "it holds no GC cells")]
    actions_options: ActionsOptions,
    #[gc(untraced = "it holds no GC cells")]
    afterwards: Afterwards,
    completion: Completion,
    timer: GcRefCell<Option<CppTimer>>,
    #[gc(untraced)]
    next_tick: Cell<usize>,
    #[gc(untraced)]
    pending_pointer_input_count: Cell<usize>,
    #[gc(untraced)]
    tick_duration_has_passed: Cell<bool>,
    #[gc(untraced)]
    tick_dispatches_scroll_actions: Cell<bool>,
    #[gc(untraced)]
    hover_checks_left: Cell<u32>,
}

pub(crate) type ActionExecutorRef = Gc<EmbedderCell<ActionExecutor>>;

static ACTION_EXECUTOR_CLASS: EmbedderClass<ActionExecutor> = EmbedderClass::new("WebDriverActionExecutor");

impl EmbedderValue for ActionExecutor {
    const CLASS: &'static EmbedderClass<Self> = &ACTION_EXECUTOR_CLASS;
}

/// https://w3c.github.io/webdriver/#dfn-wait-for-an-action-queue-token
fn wait_for_an_action_queue_token(input_state: &mut InputState) {
    // 1. Let token be a new unique identifier.
    // 2. Enqueue token in input state's actions queue.
    input_state.actions_queue.push_back(generate_random_uuid());

    // 3. Wait for token to be the first item in input state's actions queue.
    // FIXME: We should probably do this, but our WebDriver currently blocks until a given action is complete anyways,
    //        so we should never arrive here with an ongoing action (which we verify for now).
    assert_eq!(input_state.actions_queue.len(), 1);
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-actions, which completes once the actions have finished.
pub(super) fn dispatch_actions(
    vm: &Vm,
    page: PageStateRef,
    actions_by_tick: Vec<Vec<ActionObject>>,
    browsing_context: CppBrowsingContext,
    actions_options: ActionsOptions,
    afterwards: Afterwards,
    completion: Completion,
) {
    // 1. Wait for an action queue token with input state.
    let input_state = page.webdriver_input.input_state();
    wait_for_an_action_queue_token(&mut input_state.borrow_mut());

    // 2. Let actions result be the result of dispatch actions inner with input state, actions by tick, browsing
    //    context, and actions options.
    let executor = ACTION_EXECUTOR_CLASS.allocate(vm, |_| ActionExecutor {
        page,
        browsing_context,
        input_state: Rc::clone(&input_state),
        actions_by_tick,
        actions_options,
        afterwards,
        completion,
        timer: GcRefCell::default(),
        next_tick: Cell::new(0),
        pending_pointer_input_count: Cell::new(0),
        tick_duration_has_passed: Cell::new(false),
        tick_dispatches_scroll_actions: Cell::new(false),
        hover_checks_left: Cell::new(MAX_HOVER_CHECKS),
    });
    page.webdriver_input.running_actions.borrow_mut(vm).push(executor);
    process_the_next_tick(vm, executor);

    // 3. Dequeue input state's actions queue.
    //    Assert: this returns token
    let token = input_state.borrow_mut().actions_queue.pop_front();
    debug_assert!(token.is_some());

    // 4. Return actions result.
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-actions-inner, with one tick for each call
fn process_the_next_tick(vm: &Vm, executor: ActionExecutorRef) {
    if !executor.is_running() {
        return;
    }

    // 1. For each item tick actions in actions by tick:
    let Some(tick_actions) = executor.actions_by_tick.get(executor.next_tick.get()) else {
        return finish(vm, executor, Ok(()));
    };
    executor.next_tick.update(|tick| tick + 1);

    // 1. If browsing context is no longer open, return error with error code no such window.
    if executor.browsing_context.is_no_longer_open() {
        return finish(vm, executor, Err(window_not_found()));
    }

    // 2. Let tick duration be the result of computing the tick duration with argument tick actions.
    let tick_duration = compute_the_tick_duration(tick_actions);
    let scrolls = tick_actions
        .iter()
        .any(|action_object| matches!(action_object.action, Action::Scroll(_)));
    executor.tick_dispatches_scroll_actions.set(scrolls);
    executor.tick_duration_has_passed.set(false);

    // 3. Try to dispatch tick actions with input state, tick actions, tick duration, browsing context, and actions
    //    options.
    if let Err(error) = dispatch_tick_actions(vm, executor, tick_actions) {
        return finish(vm, executor, Err(error));
    }

    // 4. Wait until the following conditions are all met:
    //     * There are no pending asynchronous waits arising from the last invocation of the dispatch tick actions
    //       steps.
    //     * The user agent event loop has spun enough times to process the DOM events generated by the last invocation of
    //       the dispatch tick actions steps.
    //     * At least tick duration milliseconds have passed.
    // NB: The pointer input of the tick is the only asynchronous wait. Key and wheel input fire their events
    //     synchronously. Once both it and the tick duration have passed, the event loop spins a single time.
    end_the_tick_after(vm, executor, tick_duration);
}

fn end_the_tick_after(vm: &Vm, executor: ActionExecutorRef, milliseconds: u64) {
    let timer = CppTimer::create_single_shot(vm, milliseconds, PauseAction { executor });
    executor.timer.replace(Some(timer));
}

fn queue_the_next_tick(vm: &Vm, executor: ActionExecutorRef) {
    queue_a_task(vm, TaskSource::Unspecified, executor, process_the_next_tick);
}

fn process_the_next_tick_once_the_tick_is_over(vm: &Vm, executor: ActionExecutorRef) {
    if !executor.tick_duration_has_passed.get() || executor.pending_pointer_input_count.get() > 0 {
        return;
    }
    executor.tick_duration_has_passed.set(false);

    // NB: The events of a tick may have removed the node under the mouse. The mouse then hovers what is there now only
    //     once a frame shows it, and the events of that hover are events the tick generated.
    let document = executor.browsing_context.active_document();
    let awaits_hover = document
        .as_ref()
        .is_some_and(|document| mouse_has_yet_to_hover_after_removal(vm, DomNode::from(document.cell())));
    if !awaits_hover {
        executor.hover_checks_left.set(MAX_HOVER_CHECKS);
    } else if let Some(hover_checks_left) = executor.hover_checks_left.get().checked_sub(1) {
        executor.hover_checks_left.set(hover_checks_left);
        return end_the_tick_after(vm, executor, HOVER_CHECK_INTERVAL);
    }

    // NB: Wheel input scrolls smoothly, so the scrolls that the tick's scroll actions started are pending asynchronous
    //     waits too.
    let Some(document) = document.filter(|_| executor.tick_dispatches_scroll_actions.get()) else {
        return queue_the_next_tick(vm, executor);
    };
    let realm = document.relevant_settings_object().realm();
    with_temporary_execution_context_and_callbacks(realm, || {
        let promises = MarkedVec::new(vm);
        for hosted_document in executor.page.hosted_documents(vm).values().iter() {
            wait_for_wheel_scrolls(hosted_document, &mut |promise| promises.push(promise.raw()));
        }
        if promises.is_empty() {
            return queue_the_next_tick(vm, executor);
        }
        wait_for_all(
            vm,
            realm,
            &promises.values(),
            executor,
            queue_the_next_tick,
            |vm, executor, _| queue_the_next_tick(vm, executor),
        );
    });
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-tick-actions
fn dispatch_tick_actions(
    vm: &Vm,
    executor: ActionExecutorRef,
    tick_actions: &[ActionObject],
) -> Result<(), WebDriverError> {
    // 1. For each action object in tick actions:
    for action_object in tick_actions {
        // 1. Let input id be equal to the value of action object's id property.
        // 2. Let source type be equal to the value of action object's type property.
        // NOTE: We don't actually need this, we can determine the event to fire based on the subtype.
        // NB: Sending a key runs script, so nothing holds on to the input state as the input is sent.
        let input = executor.dispatch_an_action(vm, action_object)?;
        if let Some(input) = input {
            // NB: A key goes to the page even once the frame was removed, and a pointer needs the navigable.
            let document = executor
                .browsing_context
                .active_document()
                .filter(|document| matches!(input, Input::Key(_)) || document.navigable().is_some())
                .ok_or_else(window_not_found)?;
            executor.send(vm, executor, &document, &input);
        }

        // 9. If subtype is "keyDown", append a copy of action object with the subtype property changed to "keyUp" to
        //    input state's input cancel list.
        // 10. If subtype is "pointerDown", append a copy of action object with the subtype property changed to
        //     "pointerUp" to input state's input cancel list.
        let undo_action = match &action_object.action {
            Action::KeyDown { value } => Action::KeyUp { value: *value },
            Action::PointerDown(fields) => Action::PointerUp(fields.clone()),
            _ => continue,
        };
        executor.input_state.borrow_mut().input_cancel_list.push(ActionObject {
            id: action_object.id.clone(),
            action: undo_action,
        });
    }

    // 2. Return success with data null.
    Ok(())
}

impl ActionExecutor {
    /// Whether the page still keeps this, which it does not once the actions have finished or were dropped.
    fn is_running(&self) -> bool {
        let running_actions = self.page.webdriver_input.running_actions.borrow();
        running_actions
            .iter()
            .any(|executor| core::ptr::eq(&raw const ***executor, self))
    }

    /// Steps 3 to 8 of https://w3c.github.io/webdriver/#dfn-dispatch-tick-actions, which return what to send to the page.
    fn dispatch_an_action(&self, vm: &Vm, action_object: &ActionObject) -> Result<Option<Input>, WebDriverError> {
        let mut input_state = self.input_state.borrow_mut();

        // 5. Let global key state be the result of get the global key state with input state.
        let global_key_state = input_state.get_the_global_key_state();

        // 3. Let source be the result of get an input source given input state and input id.
        // 4. Assert: source is not undefined.
        let source = input_state
            .get_an_input_source(&action_object.id)
            .expect("the source of an action is in the input state");

        // 6. Let subtype be action object's subtype.
        // 7. Let algorithm be the value of the column dispatch action algorithm from the following table where the
        //    source type column is source type and the subtype column is equal to subtype.
        //
        // source type | subtype         | Dispatch action algorithm
        // ---------------------------------------------------------------
        // "none"      | "pause"         | Dispatch a pause action
        // "key"       | "pause"         | Dispatch a pause action
        // "key"       | "keyDown"       | Dispatch a keyDown action
        // "key"       | "keyUp"         | Dispatch a keyUp action
        // "pointer"   | "pause"         | Dispatch a pause action
        // "pointer"   | "pointerDown"   | Dispatch a pointerDown action
        // "pointer"   | "pointerUp"     | Dispatch a pointerUp action
        // "pointer"   | "pointerMove"   | Dispatch a pointerMove action
        // "pointer"   | "pointerCancel" | Dispatch a pointerCancel action
        // "wheel"     | "pause"         | Dispatch a pause action
        // "wheel"     | "scroll"        | Dispatch a scroll action

        // 8. Try to run algorithm with arguments action object, source, global key state, tick duration, browsing
        //    context, and actions options.
        Ok(match (&action_object.action, source) {
            // https://w3c.github.io/webdriver/#dfn-dispatch-a-pause-action
            // 1. Return success with data null.
            (Action::Pause { .. }, _) => None,
            (Action::KeyDown { value }, InputSource::Key(source)) => {
                Some(dispatch_a_key_down_action(*value, source, global_key_state))
            }
            (Action::KeyUp { value }, InputSource::Key(source)) => {
                dispatch_a_key_up_action(*value, source, global_key_state)
            }
            (Action::PointerDown(fields), InputSource::Pointer(source)) => {
                dispatch_a_pointer_down_action(fields, source, global_key_state)
            }
            (Action::PointerUp(fields), InputSource::Pointer(source)) => {
                dispatch_a_pointer_up_action(fields, source, global_key_state)
            }
            (Action::PointerMove(fields), InputSource::Pointer(source)) => {
                dispatch_a_pointer_move_action(vm, self, fields, source, global_key_state)?
            }
            (Action::PointerCancel, InputSource::Pointer(source)) => {
                Some(dispatch_a_pointer_cancel_action(source, global_key_state)?)
            }
            (Action::Scroll(fields), InputSource::Wheel) => {
                Some(dispatch_a_scroll_action(vm, self, fields, global_key_state)?)
            }
            _ => unreachable!("the type of an action is that of its source"),
        })
    }

    fn send(&self, vm: &Vm, this: ActionExecutorRef, document: &CppDocument, input: &Input) {
        match input {
            // SAFETY: The document is live.
            Input::Key(input) => unsafe { web_webdriver_send_key_input(document.as_ptr(), input) },
            // NB: Pointer input goes through the UI process, which dispatches it to the process hosting the document
            //     under the pointer as it does the user's.
            Input::Pointer(input) => {
                self.pending_pointer_input_count.update(|count| count + 1);
                let on_handled = pending_steps(vm, this, |vm, executor| {
                    executor.pending_pointer_input_count.update(|count| count - 1);
                    process_the_next_tick_once_the_tick_is_over(vm, executor);
                });
                // SAFETY: The document and the cell of the steps are live.
                unsafe { web_webdriver_send_pointer_input(document.as_ptr(), input, on_handled, run_pending_steps) };
            }
        }
    }
}

/// Completes the command of the actions with their result.
fn finish(vm: &Vm, executor: ActionExecutorRef, result: Result<(), WebDriverError>) {
    let input = &executor.page.webdriver_input;
    input
        .running_actions
        .borrow_mut(vm)
        .retain(|running| *running != executor);
    match &executor.afterwards {
        Afterwards::Nothing => {}
        Afterwards::RemoveInputSource(id) => input.input_state().borrow_mut().remove_an_input_source(id),
        Afterwards::ResetInputState => input.reset_the_input_state(),
    }
    executor.completion.complete(vm, executor.page, result);
}

/// Continue dispatching actions after the pause, https://w3c.github.io/webdriver/#dfn-dispatch-actions-inner
#[derive(Clone, Trace)]
struct PauseAction {
    executor: ActionExecutorRef,
}

impl WaitingSteps for PauseAction {
    fn run(self, vm: &Vm) {
        let Self { executor } = self;
        executor.timer.borrow_mut(vm).take();
        executor.tick_duration_has_passed.set(true);
        process_the_next_tick_once_the_tick_is_over(vm, executor);
    }
}
